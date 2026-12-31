//! `/memory`: what Meccha remembers, why, and one key to change or forget
//! it. What the person asked for comes first, then what Meccha noted by
//! itself and what worked before, then the files that load with them.

use super::*;
use crate::composer::editor::{composer_edit, LineEditor};
use crate::evolve::Lesson;
use crate::input::Key;
use crate::memory::{self, Scope};
use crate::page::{self, Page};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// Something the person asked for, in the feedback note at this path.
    Lesson(PathBuf, Lesson),
    /// A note: its store, and its name inside it.
    Note(PathBuf, String),
    /// How something was done that a check proved.
    Method(PathBuf),
    /// A skill that waits to be taken up.
    Skill(String, PathBuf),
    /// A file of instructions.
    File(PathBuf),
}

impl What {
    fn path(&self) -> PathBuf {
        match self {
            What::Lesson(path, _) | What::Method(path) | What::Skill(_, path) | What::File(path) => path.clone(),
            What::Note(root, rel) => root.join(rel),
        }
    }
}

struct Item {
    section: &'static str,
    text: String,
    /// Where it holds, when it is from, how it went.
    detail: String,
    /// The detail says that something is wrong with it.
    look: bool,
    what: What,
}

const WAITING: &str = "Waiting for you";
const ASKED: &str = "You asked me to";
const NOTED: &str = "I noted";
const WORKED: &str = "What worked before";
const FILES: &str = "Files";

fn clean(text: &str) -> String {
    meccha_stage::clean::clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn day(rfc3339: &str) -> String {
    let Ok(then) = chrono::DateTime::parse_from_rfc3339(rfc3339) else { return String::new() };
    let then = then.with_timezone(&chrono::Local);
    match (chrono::Local::now().date_naive() - then.date_naive()).num_days() {
        ..=0 => "today".to_string(),
        1 => "yesterday".to_string(),
        2..=300 => then.format("%-d %b").to_string(),
        _ => then.format("%-d %b %Y").to_string(),
    }
}

fn joined(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

fn everywhere(agent: &Agent) -> PathBuf {
    memory::global_root(&agent.runtime.config_dir).join("notes/feedback.md")
}

/// Everything there is, section by section.
fn collect(agent: &Agent) -> Vec<Item> {
    let cwd = &agent.runtime.cwd;
    let config_dir = &agent.runtime.config_dir;
    let limits = agent.runtime.loaded.settings.memory.limits();
    let mut items = Vec::new();

    for skill in memory::skills::pending(cwd) {
        let from = if skill.trust == memory::Trust::Trusted { "learned from work that a check proved" } else { "learned while web text was around: read it first" };
        items.push(Item { section: WAITING, text: clean(&format!("Skill {}: {}", skill.name, skill.description)), detail: from.to_string(), look: skill.trust != memory::Trust::Trusted, what: What::Skill(skill.name, skill.path) });
    }

    let _ = evolve::migrate_lessons(cwd);
    let credit = memory::credit::entries(cwd, &memory::credit::project_skills(cwd));
    for (path, scope) in [(evolve::feedback_path(cwd), "here"), (everywhere(agent), "everywhere")] {
        let rows = evolve::feedback_rows_at(&path);
        let loading = memory::view::lessons_that_load(rows.iter().rev().map(|(row, _)| row.len() + 2), &limits);
        let carried = !rows.is_empty() && scope == "here" && crate::security::gitcfg::carried(&path);
        for (at, (_, lesson)) in rows.into_iter().rev().enumerate() {
            let id = memory::credit::lesson_id(&lesson.lesson);
            let poor = credit.iter().find(|e| e.id == id && e.tally.suggests_removal());
            let (detail, look) = match poor {
                _ if at >= loading => ("too much to load · forget some".to_string(), true),
                Some(entry) => (format!("{} · forget it?", entry.tally.line()), true),
                None if carried => ("came with this repository".to_string(), true),
                None => (joined(&[scope, &day(&lesson.created_at)]), false),
            };
            items.push(Item { section: ASKED, text: clean(&lesson.lesson), detail, look, what: What::Lesson(path.clone(), lesson) });
        }
    }

    let here = memory::own::stores(cwd).into_iter().map(|root| (root, Scope::Project, "here"));
    for (root, scope, place) in here.chain([(memory::global_root(config_dir), Scope::Global, "everywhere")]) {
        let used = memory::usage::load(&root);
        for note in memory::notes::note_states(&root, scope).into_values().filter(|n| !n.is_feedback() && !n.is_rollup()) {
            let times = used.get(&note.rel).map(|reads| reads.len()).unwrap_or(0);
            let (detail, look) = if note.status == memory::Status::Superseded {
                ("replaced by a newer note".to_string(), false)
            } else if note.stale {
                ("its source changed since · check it".to_string(), true)
            } else if note.doubtful() {
                ("rests on something doubtful · check it".to_string(), true)
            } else {
                let when = note.updated.map(|t| day(&t.to_rfc3339())).unwrap_or_default();
                let read = if times > 0 { format!("read {}", pluralize(times, "time")) } else { String::new() };
                (joined(&[place, &read, &when]), false)
            };
            let text = if note.summary.trim().is_empty() { note.stem().replace(['-', '_'], " ") } else { note.summary.clone() };
            items.push(Item { section: NOTED, text: clean(&text), detail, look, what: What::Note(root.clone(), note.rel) });
        }
    }

    let root = memory::methods::root(config_dir);
    let mut methods = memory::methods::all(&root);
    methods.sort_by(|a, b| b.ts.cmp(&a.ts));
    for method in methods {
        let (detail, look) = if method.failed > method.helped {
            ("stopped helping · not used any more".to_string(), true)
        } else {
            let helped = if method.helped > 0 { format!("helped {}", pluralize(method.helped as usize, "time")) } else { String::new() };
            (joined(&[&helped, &day(&method.ts)]), false)
        };
        items.push(Item { section: WORKED, text: clean(&method.request), detail, look, what: What::Method(memory::methods::path(&root, &method.id)) });
    }

    // What loaded at the start, and what was written since.
    let mut files: Vec<PathBuf> = agent.runtime.loaded.memory_files.iter().map(PathBuf::from).collect();
    let written = ["MECCHA.md", "AGENTS.md", ".meccha/MECCHA.md", ".meccha/memory/INDEX.md", "MECCHA.local.md"].map(|name| cwd.join(name));
    for path in written.into_iter().chain([memory::project_root(cwd).join("INDEX.md")]) {
        if !files.contains(&path) {
            files.push(path);
        }
    }
    let lessons = [evolve::feedback_path(cwd), everywhere(agent)];
    for path in files.into_iter().filter(|p| !lessons.contains(p)) {
        let Some(text) = std::fs::read_to_string(&path).ok().filter(|t| !t.trim().is_empty()) else { continue };
        let detail = format!("{} · {}", commands::memory_kind(&path, cwd), pluralize(text.lines().count(), "line"));
        items.push(Item { section: FILES, text: clean(&nice_path(&path, cwd)), detail, look: false, what: What::File(path) });
    }
    items
}

/// The page for one item, to read.
fn reading(item: &Item, cwd: &Path, width: usize, color: bool) -> (String, Vec<String>) {
    let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
    let room = width.saturating_sub(4).clamp(16, 100);
    let wrapped = |text: &str, hex: &str| theme::wrap_plain(&meccha_stage::clean::clean(text), room).into_iter().map(|l| format!("  {}", theme::paint_hex(hex, &l, color))).collect::<Vec<_>>();
    let path = item.what.path();
    let mut lines = Vec::new();
    if let What::Method(path) = &item.what {
        let Some(method) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<memory::methods::Method>(&t).ok()) else { return ("Gone".into(), lines) };
        lines.extend(wrapped(&method.request, theme::TEXT));
        let mut part = |title: &str, rows: &[String], numbered: bool| {
            if rows.is_empty() {
                return;
            }
            lines.push(String::new());
            lines.push(format!("  {}", muted(title)));
            for (at, row) in rows.iter().enumerate() {
                let lead = if numbered { format!("{:>2}  ", at + 1) } else { "    ".to_string() };
                for (i, line) in theme::wrap_plain(&meccha_stage::clean::clean(row), room.saturating_sub(4)).iter().enumerate() {
                    lines.push(format!("  {}{}", if i == 0 { muted(&lead) } else { "    ".into() }, theme::paint_hex(theme::TEXT, line, color)));
                }
            }
        };
        part("What was done", &method.steps, true);
        part("What did not work", &method.dead_ends, false);
        part("What proved it", &method.proof, false);
        lines.push(String::new());
        let took = if method.seconds > 0 { format!("took {}", crate::mission::short_duration(method.seconds as i64)) } else { String::new() };
        lines.push(format!("  {}", muted(&joined(&[&clean(&method.model), &took, &day(&method.ts)]))));
        return ("What worked".into(), lines);
    }
    if let What::Lesson(_, lesson) = &item.what {
        lines.extend(wrapped(&lesson.lesson, theme::TEXT));
        lines.push(String::new());
        lines.extend(wrapped(&item.detail, theme::MUTED));
    } else {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let (_, body) = memory::notes::parse_frontmatter(&text);
        for line in body.trim().lines() {
            let hex = if line.starts_with('#') { theme::BRAND } else { theme::TEXT };
            lines.extend(if line.trim().is_empty() { vec![String::new()] } else { wrapped(line, hex) });
        }
    }
    lines.push(String::new());
    lines.push(format!("  {}", muted(&theme::fit_path(&nice_path(&path, cwd), room))));
    (match item.section { FILES => item.text.clone(), WAITING => "A skill to look at".into(), section => section.to_string() }, lines)
}

/// The same in a live session.
fn say_item(item: &Item, cwd: &Path) {
    use crate::live::page as md;
    let path = item.what.path();
    match &item.what {
        What::Method(path) => {
            let Some(method) = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<memory::methods::Method>(&t).ok()) else { return md::note("It is gone.") };
            md::heading("What worked", &method.request);
            for (title, rows) in [("What was done", &method.steps), ("What did not work", &method.dead_ends), ("What proved it", &method.proof)] {
                if !rows.is_empty() {
                    md::say(&format!("### {title}"));
                    md::items(&rows.iter().map(|row| (String::new(), String::new(), row.clone())).collect::<Vec<_>>());
                }
            }
        }
        What::Lesson(_, lesson) => md::heading(item.section, &lesson.lesson),
        _ => {
            md::heading(&item.text, "");
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            md::prose(&memory::notes::parse_frontmatter(&text).1, true);
        }
    }
    md::note(&joined(&[&item.detail, &nice_path(&path, cwd)]));
}

/// The name of an item in a command line.
fn item_id(item: &Item) -> String {
    crate::live::page::id(&[&item.what.path().to_string_lossy(), &item.text])
}

/// The list in a live session, with what can be done about each.
fn say_memory(page: &MemoryPage) {
    use crate::live::page as md;
    let tokens = page.agent.runtime.loaded.memory.len() / 4;
    let about = if tokens > 0 { format!("{} tokens of it load with every session.", theme::format_tokens(tokens)) } else { "Kept on this machine.".to_string() };
    md::heading("Memory", &about);
    let mut sections: Vec<&str> = page.items.iter().map(|i| i.section).collect();
    sections.dedup();
    for section in sections {
        md::say(&format!("### {section}"));
        let cells = |i: &Item| vec![i.text.clone(), format!("{}{}", if i.look { "⚠ " } else { "" }, i.detail), item_id(i)];
        md::table(&["What", "About it", "Id"], &page.items.iter().filter(|i| i.section == section).map(cells).collect::<Vec<_>>());
    }
    md::note("/memory read <id> shows one, /memory forget <id> forgets it, /memory change <id> <words> says it anew, /memory undo takes the last change back. A line that begins with # is remembered.");
    let items = page.items.iter().map(|i| {
        let id = item_id(i);
        let mut actions = vec![md::action("Read", format!("/memory read {id}"))];
        if let What::Skill(name, _) = &i.what {
            actions.push(md::action("Take it up", format!("/memory adopt {name}")));
        }
        if let What::Lesson(path, _) = &i.what {
            let all = *path == everywhere(page.agent);
            actions.push(md::action(if all { "Only in this project" } else { "Everywhere" }, format!("/memory move {id}")));
        }
        if !matches!(i.what, What::File(_)) {
            actions.push(md::action("Forget", format!("/memory forget {id}")));
        }
        json!({"id": id, "section": i.section, "text": i.text, "about": i.detail, "look": i.look, "path": i.what.path(), "change": matches!(i.what, What::Lesson(..)).then(|| format!("/memory change {id} ")), "actions": actions})
    });
    md::data("memory", json!({"items": items.collect::<Vec<_>>()}));
}

/// What `/memory undo` takes back.
static LAST: std::sync::Mutex<Option<Undo>> = std::sync::Mutex::new(None);

/// `/memory read|forget|move <id>`, `/memory change <id> <words>` and
/// `/memory undo`: what the keys of the page do.
pub(super) fn memory_act(agent: &mut Agent, act: &str, words: &str, color: bool) {
    let mut page = MemoryPage::new(agent, 0, color);
    if act == "undo" {
        page.undo = LAST.lock().unwrap().take();
        page.take_back();
        return match page.notice.as_str() {
            "Taken back" => out_ok("Taken back", color),
            why => out_note(why, color),
        };
    }
    let (id, words) = words.split_once(char::is_whitespace).unwrap_or((words, ""));
    let Some(at) = page.items.iter().position(|i| item_id(i) == id) else {
        return out_err(&format!("Nothing is remembered under the id {id} · /memory lists what is"), color);
    };
    page.at = at;
    match act {
        "read" if live::on() => return say_item(&page.items[at], &page.agent.runtime.cwd),
        "read" => {
            let (title, lines) = reading(&page.items[at], &page.agent.runtime.cwd, out_width(), color);
            out_heading(&title, color);
            return print_lines(&lines);
        }
        "forget" => page.forget(),
        "move" => page.move_lesson(),
        _ if words.trim().is_empty() => return out_usage("/memory change <id> <words>", color),
        _ if !matches!(page.items[at].what, What::Lesson(..)) => {
            let path = page.items[at].what.path();
            return commands::open_in_editor(&path, &page.agent.runtime.cwd.clone(), color);
        }
        _ => page.rewrite(words.to_string()),
    }
    match (page.done.pop(), page.undo.take()) {
        (Some(said), undo @ Some(_)) => {
            *LAST.lock().unwrap() = undo;
            out_ok_hint(&said, "/memory undo takes it back", color);
        }
        _ if page.notice.is_empty() => out_note("It says that already", color),
        _ => out_err(&page.notice, color),
    }
}

/// Files as they were before a change and after it.
struct Undo {
    said: String,
    files: Vec<(PathBuf, Option<Vec<u8>>, Option<Vec<u8>>)>,
    prompt: String,
}

struct MemoryPage<'a> {
    agent: &'a mut Agent,
    color: bool,
    items: Vec<Item>,
    at: usize,
    width: usize,
    search: Option<String>,
    /// The words of the selected lesson, being changed.
    editor: Option<LineEditor>,
    open: Option<page::Text>,
    undo: Option<Undo>,
    notice: String,
    /// A file to open in the person's editor once the page is closed.
    edit: Option<PathBuf>,
    done: Vec<String>,
}

impl<'a> MemoryPage<'a> {
    fn new(agent: &'a mut Agent, at: usize, color: bool) -> Self {
        let items = collect(agent);
        Self { agent, color, items, at, width: 80, search: None, editor: None, open: None, undo: None, notice: String::new(), edit: None, done: Vec::new() }
    }

    fn found(&self) -> Vec<usize> {
        let words: Vec<String> = self.search.iter().flat_map(|q| q.to_lowercase().split_whitespace().map(str::to_string).collect::<Vec<_>>()).collect();
        let text = |i: &Item| format!("{} {} {}", i.section, i.text, i.detail).to_lowercase();
        (0..self.items.len()).filter(|at| words.iter().all(|w| text(&self.items[*at]).contains(w))).collect()
    }

    fn step(&mut self, by: isize) {
        let found = self.found();
        let here = found.iter().position(|i| *i == self.at).unwrap_or(0) as isize;
        if let Some(at) = found.get((here + by).clamp(0, found.len().saturating_sub(1) as isize) as usize) {
            self.at = *at;
        }
    }

    /// Do something to `paths`, so that `u` can take it back.
    fn change(&mut self, said: String, paths: Vec<PathBuf>, act: impl FnOnce(&mut Agent) -> Result<()>) {
        let read = |path: &PathBuf| std::fs::read(path).ok();
        let before: Vec<_> = paths.iter().map(read).collect();
        let prompt = self.agent.system_prompt.clone();
        match act(self.agent) {
            Ok(()) => {
                let files = paths.iter().zip(before).map(|(path, before)| (path.clone(), before, read(path))).collect();
                self.notice = format!("{said} · u takes it back");
                self.done.push(said.clone());
                self.undo = Some(Undo { said, files, prompt });
            }
            Err(err) => self.notice = format!("{err:#}"),
        }
        self.items = collect(self.agent);
        self.at = self.at.min(self.items.len().saturating_sub(1));
    }

    fn take_back(&mut self) {
        let Some(undo) = self.undo.take() else {
            self.notice = "Nothing to take back".to_string();
            return;
        };
        if undo.files.iter().any(|(path, _, after)| std::fs::read(path).ok() != *after) {
            self.notice = "It has changed since, so it was left as it is".to_string();
            return;
        }
        for (path, before, _) in &undo.files {
            let result = match before {
                Some(bytes) => crate::durable::write_atomic(path, bytes, None),
                None => std::fs::remove_file(path).or_else(|e| if path.exists() { Err(e) } else { Ok(()) }),
            };
            if let Err(err) = result {
                self.notice = format!("Could not take it back: {err}");
                return;
            }
        }
        self.agent.system_prompt = undo.prompt;
        self.done.retain(|said| *said != undo.said);
        self.notice = "Taken back".to_string();
        self.items = collect(self.agent);
    }

    fn forget(&mut self) {
        let Some(item) = self.items.get(self.at) else { return };
        let said = format!("Forgot “{}”", theme::truncate_visible(&item.text, 48));
        match item.what.clone() {
            What::Lesson(path, lesson) => self.change(said, vec![path.clone()], move |agent| {
                anyhow::ensure!(evolve::replace_lesson_at(&path, &lesson, None)?, "It was already gone");
                in_prompt(agent, &lesson, None);
                Ok(())
            }),
            What::Note(root, rel) => {
                let index = root.join("INDEX.md");
                self.change(said, vec![root.join(&rel), index.clone()], move |_| {
                    std::fs::remove_file(root.join(&rel))?;
                    // Its line in the index would point nowhere.
                    if let Ok(text) = std::fs::read_to_string(&index) {
                        let note = memory::notes::NoteInfo { rel, ..Default::default() };
                        let kept: String = text.lines().filter(|l| !memory::view::line_mentions(l, &note)).map(|l| format!("{l}\n")).collect();
                        if kept.lines().count() < text.lines().count() {
                            std::fs::write(&index, kept)?;
                        }
                    }
                    Ok(())
                })
            }
            What::Method(path) | What::Skill(_, path) => self.change(said, vec![path.clone()], move |_| Ok(std::fs::remove_file(&path)?)),
            What::File(_) => self.notice = "This is a file of its own: e opens it".to_string(),
        }
    }

    fn move_lesson(&mut self) {
        let here = evolve::feedback_path(&self.agent.runtime.cwd);
        let all = everywhere(self.agent);
        match self.items.get(self.at).map(|i| i.what.clone()) {
            Some(What::Lesson(from, lesson)) => {
                let (to, said) = if from == here { (all, "Now holds everywhere") } else { (here, "Now holds in this project") };
                self.change(said.to_string(), vec![from.clone(), to.clone()], move |_| {
                    evolve::add_lesson_at(&to, &lesson)?;
                    evolve::replace_lesson_at(&from, &lesson, None)?;
                    Ok(())
                });
            }
            _ => self.notice = "Only what you asked for can hold here or everywhere".to_string(),
        }
    }

    fn rewrite(&mut self, words: String) {
        let Some(What::Lesson(path, lesson)) = self.items.get(self.at).map(|i| i.what.clone()) else { return };
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() || words == lesson.lesson {
            return;
        }
        let new = Lesson { lesson: words, created_at: chrono::Utc::now().to_rfc3339() };
        self.change("Changed".to_string(), vec![path.clone()], move |agent| {
            anyhow::ensure!(evolve::replace_lesson_at(&path, &lesson, Some(&new))?, "It is not there any more");
            in_prompt(agent, &lesson, Some(&new));
            Ok(())
        });
    }

    fn row(&self, at: usize, width: usize) -> String {
        let (item, color) = (&self.items[at], self.color);
        let chosen = at == self.at;
        let pointer = if chosen { theme::paint_bold(theme::BRAND, theme::glyph::POINTER, color) } else { " ".into() };
        if let Some(editor) = self.editor.as_ref().filter(|_| chosen) {
            // The part around the cursor stays in view.
            let (before, after) = editor.text.split_at(editor.cursor);
            let mark = if color { theme::paint_hex(theme::BRAND, "▏", color) } else { "▏".to_string() };
            let room = width.saturating_sub(6);
            let skip = theme::str_width(before).saturating_sub(room.saturating_sub(8));
            let before: String = before.chars().skip(skip).collect();
            return theme::truncate_visible(&format!("  {pointer} {}{mark}{}", theme::paint_hex(theme::TEXT, &before, color), theme::paint_hex(theme::TEXT, after, color)), width);
        }
        let detail_w = if width >= 70 { theme::str_width(&item.detail) } else { 0 };
        let room = width.saturating_sub(4 + if detail_w > 0 { detail_w + 2 } else { 0 } + 1);
        let text = theme::truncate_visible(&item.text, room);
        let text = if chosen { theme::paint_bold(theme::BRAND, &text, color) } else { theme::paint_hex(theme::TEXT, &text, color) };
        if detail_w == 0 {
            return format!("  {pointer} {text}{}", if item.look { format!(" {}", theme::paint_hex(theme::WARNING, theme::glyph::WARN, color)) } else { String::new() });
        }
        format!("  {pointer} {}  {}", theme::pad_visible(&text, room), theme::paint_hex(if item.look { theme::WARNING } else { theme::MUTED }, &item.detail, color))
    }
}

/// The lesson in this session's prompt becomes `new`, or leaves it. Ones
/// loaded at the start are `- text (day)` rows; ones added since are
/// `- Learned lesson: text`.
fn in_prompt(agent: &mut Agent, lesson: &Lesson, new: Option<&Lesson>) {
    let (text, day) = (lesson.lesson.trim(), lesson.created_at.get(..10).unwrap_or(""));
    let added = new.map(|n| format!("- Learned lesson: {}\n", n.lesson)).unwrap_or_default();
    for row in [format!("\n- Learned lesson: {text}\n"), format!("\n- {text} ({day})\n"), format!("\n- {text}\n")] {
        if agent.system_prompt.contains(&row) {
            agent.system_prompt = agent.system_prompt.replacen(&row, &format!("\n{added}"), 1);
            return;
        }
    }
    agent.system_prompt.push_str(&if added.is_empty() { added } else { format!("\n{added}") });
}

/// The list: a title for each section, its rows, a blank between them.
fn list(page: &MemoryPage, width: usize) -> (Vec<String>, usize) {
    let color = page.color;
    let found = page.found();
    let (mut out, mut at, mut section) = (Vec::new(), 0, "");
    for index in &found {
        let item = &page.items[*index];
        if item.section != section {
            if !out.is_empty() {
                out.push(String::new());
            }
            section = item.section;
            let count = found.iter().filter(|i| page.items[**i].section == section).count().to_string();
            let hex = if section == WAITING { theme::WARNING } else { theme::TEXT };
            let gap = width.saturating_sub(3 + theme::str_width(section) + count.len()).max(1);
            out.push(format!("  {}{}{}", theme::paint_hex(hex, section, color), " ".repeat(gap), theme::paint_hex(theme::MUTED, &count, color)));
        }
        if *index == page.at {
            at = out.len();
        }
        out.push(page.row(*index, width));
    }
    (out, at)
}

impl Page for MemoryPage<'_> {
    fn rows(&mut self, width: usize, height: usize) -> Vec<String> {
        let color = self.color;
        self.width = width;
        if let Some(open) = &mut self.open {
            return open.rows(width, height);
        }
        let found = self.found();
        if !found.contains(&self.at) {
            self.at = found.first().copied().unwrap_or(self.at);
        }
        let muted = |text: &str| theme::paint_hex(theme::MUTED, text, color);
        let tokens = self.agent.runtime.loaded.memory.len() / 4;
        let mut out = vec![match &self.search {
            Some(query) => format!("  {}  {}", theme::paint_bold(theme::TEXT, "Memory", color), theme::paint_bold(theme::BRAND, &format!("/{query}▏"), color)),
            None if tokens > 0 => sheet_title("Memory", &format!("{} tokens of it load with every session", theme::format_tokens(tokens)), width, color),
            None => sheet_title("Memory", "kept on this machine", width, color),
        }];
        out.push(String::new());
        let (lines, at) = list(self, width);
        if lines.is_empty() {
            let empty = if self.search.is_some() { "Nothing here has those words" } else { "Nothing yet. Start a line with # to have one thing remembered, or run /init to teach Meccha this project." };
            out.extend(theme::wrap_plain(empty, width.saturating_sub(4)).iter().map(|l| format!("  {}", muted(l))));
        }
        // What the row had no room for stands below the list.
        let item = self.items.get(self.at).filter(|_| !lines.is_empty());
        let mut below: Vec<String> = Vec::new();
        if !self.notice.is_empty() {
            below.push(format!("  {}", theme::paint_hex(theme::WARNING, &theme::truncate_visible(&self.notice, width.saturating_sub(4)), color)));
        } else if let Some(item) = item.filter(|_| width < 70) {
            below.push(format!("  {}", theme::paint_hex(if item.look { theme::WARNING } else { theme::MUTED }, &theme::truncate_visible(&item.detail, width.saturating_sub(4)), color)));
        } else if !self.agent.runtime.loaded.settings.memory.limits().keep_methods {
            below.push(format!("  {}", muted("What works is not being kept · /config turns it on")));
        }
        below.resize(1, String::new());
        let body = height.saturating_sub(out.len() + 4).max(1);
        let top = if at < 2 { 0 } else { crate::viewer::pager::reveal(0, at, at + 1, lines.len(), body) };
        out.extend(lines.into_iter().skip(top).take(body));
        out.resize(height.saturating_sub(3), String::new());
        out.extend(below);
        out.push(String::new());
        let mut keys: Vec<(&str, &str)> = Vec::new();
        if self.editor.is_some() {
            keys.extend([("enter", "keep"), ("esc", "leave as it was")]);
        } else if self.search.is_some() {
            keys.extend([("enter", "read"), ("esc", "show all")]);
        } else {
            match item.map(|i| &i.what) {
                Some(What::Lesson(..)) => keys.extend([("enter", "read"), ("e", "edit"), ("d", "forget")]),
                Some(What::Note(..)) => keys.extend([("enter", "read"), ("e", "edit"), ("d", "forget")]),
                Some(What::Method(..)) => keys.extend([("enter", "read"), ("d", "forget")]),
                Some(What::Skill(..)) => keys.extend([("a", "take it up"), ("enter", "read"), ("d", "drop")]),
                Some(What::File(..)) => keys.extend([("enter", "read"), ("e", "edit")]),
                None => {}
            }
            // A narrow footer drops the last ones: the way out stays.
            keys.push(("esc", "done"));
            if self.undo.is_some() {
                keys.push(("u", "take back"));
            }
            if matches!(item.map(|i| &i.what), Some(What::Lesson(..))) {
                keys.push(("s", "here/everywhere"));
            }
            if !self.items.is_empty() {
                keys.push(("/", "search"));
            }
        }
        out.push(page::footer(&keys, width, color));
        out
    }

    fn key(&mut self, key: Key) -> bool {
        if let Some(open) = &mut self.open {
            if !open.key(key) {
                self.open = None;
            }
            return true;
        }
        if let Some(editor) = &mut self.editor {
            match key {
                Key::Enter => {
                    let words = std::mem::take(&mut editor.text);
                    self.editor = None;
                    self.rewrite(words);
                }
                Key::Esc | Key::Ctrl('c' | 'd') => self.editor = None,
                key => composer_edit(editor, &key, &self.agent.runtime.cwd),
            }
            return true;
        }
        self.notice.clear();
        match (&key, &mut self.search) {
            (Key::Ctrl('c' | 'd'), _) => return false,
            (Key::Esc, search @ Some(_)) => {
                *search = None;
                return true;
            }
            (Key::Backspace, search @ Some(_)) => {
                if search.as_mut().is_some_and(|q| q.pop().is_none()) {
                    *search = None;
                }
                return true;
            }
            (Key::Char(c), Some(query)) => {
                query.push(*c);
                return true;
            }
            _ => {}
        }
        match key {
            Key::Esc | Key::Char('q') => return false,
            Key::Up | Key::Char('k') | Key::Mouse { button: 64, .. } => self.step(-1),
            Key::Down | Key::Char('j') | Key::Mouse { button: 65, .. } => self.step(1),
            Key::PageUp => self.step(-10),
            Key::PageDown => self.step(10),
            Key::Home => self.step(isize::MIN / 2),
            Key::End => self.step(isize::MAX / 2),
            Key::Char('/') => self.search = Some(String::new()),
            Key::Char('u') => self.take_back(),
            Key::Char('d') | Key::Delete => self.forget(),
            Key::Char('s') => self.move_lesson(),
            Key::Enter => {
                if let Some(item) = self.items.get(self.at) {
                    let (title, lines) = reading(item, &self.agent.runtime.cwd, self.width, self.color);
                    self.open = Some(page::Text::new(&title, lines, self.color));
                }
            }
            Key::Char('e') => match self.items.get(self.at).map(|i| &i.what) {
                Some(What::Lesson(_, lesson)) => {
                    let mut editor = LineEditor::default();
                    editor.set(lesson.lesson.clone());
                    self.editor = Some(editor);
                }
                Some(What::Method(_)) => self.notice = "This is what happened, so it is not edited: d forgets it".to_string(),
                Some(what) if crate::composer::editor_program().is_some() => {
                    self.edit = Some(what.path());
                    return false;
                }
                Some(what) => self.notice = format!("Set $EDITOR to edit {} from here", nice_path(&what.path(), &self.agent.runtime.cwd)),
                None => {}
            },
            Key::Char('a') => {
                if let Some(What::Skill(name, _)) = self.items.get(self.at).map(|i| i.what.clone()) {
                    self.notice = match commands::adopt_skill(self.agent, &name) {
                        Ok(_) => {
                            self.done.push(format!("Took up the skill {name}"));
                            format!("{name} is a skill of this project now, from the next session")
                        }
                        Err(err) => format!("{err:#}"),
                    };
                    self.items = collect(self.agent);
                    self.at = self.at.min(self.items.len().saturating_sub(1));
                }
            }
            _ => {}
        }
        true
    }

    fn next_look(&self) -> Option<Duration> {
        None
    }
}

/// Bare `/memory`.
pub(crate) fn memory_command(agent: &mut Agent, color: bool) {
    if live::on() {
        let page = MemoryPage::new(agent, 0, color);
        if !page.items.is_empty() {
            return say_memory(&page);
        }
    }
    let mut at = 0;
    let mut done: Vec<String> = Vec::new();
    loop {
        let mut page = MemoryPage::new(agent, at, color);
        if !page::show(&mut page, color) {
            let width = out_width();
            page.at = usize::MAX;
            let (lines, _) = list(&page, width);
            if lines.is_empty() {
                out_note("Nothing remembered yet · /init teaches Meccha this project · # <lesson> remembers one thing", color);
                return;
            }
            write_out(&format!("{}\n\n", sheet_title("Memory", "what loads and what is looked up", width, color)));
            print_lines(&lines);
            write_out("\n");
            out_note("# <lesson> remembers one thing · /memory search <words> finds more", color);
            return;
        }
        at = page.at;
        done.append(&mut page.done);
        let Some(path) = page.edit.take() else { break };
        let cwd = agent.runtime.cwd.clone();
        commands::open_in_editor(&path, &cwd, color);
    }
    // The transcript keeps what changed, not every step.
    match done.as_slice() {
        [] => {}
        [one] => out_ok(one, color),
        many => out_ok(&format!("{} changes to what Meccha remembers", many.len()), color),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_forgotten_changed_or_moved_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut agent = crate::agent::tests::mock_agent(dir.path(), "http://127.0.0.1:9", 100_000);
        let cwd = agent.runtime.cwd.clone();
        let notes = memory::project_root(&cwd);
        evolve::record_lesson(&cwd, "Run tests with pytest -q").unwrap();
        std::fs::write(notes.join("release.md"), "---\ndescription: Release steps\n---\nTag, then push.\n").unwrap();
        std::fs::write(notes.join("INDEX.md"), "- release.md: steps\n- other\n").unwrap();
        let lessons = || std::fs::read_to_string(evolve::feedback_path(&cwd)).unwrap();
        let before = lessons();
        agent.system_prompt.push_str("\n- Learned lesson: Run tests with pytest -q\n");
        let prompt = agent.system_prompt.clone();
        let mut page = MemoryPage::new(&mut agent, 0, false);

        // Forgotten: out of the file and out of this session, until u.
        assert_eq!(page.items[0].section, ASKED);
        page.key(Key::Char('d'));
        assert!(!lessons().contains("pytest") && !page.agent.system_prompt.contains("pytest"));
        page.key(Key::Char('u'));
        assert_eq!((lessons(), page.agent.system_prompt.clone()), (before.clone(), prompt));

        // Changed in place.
        page.key(Key::Char('e'));
        page.key(Key::Char('!'));
        page.key(Key::Enter);
        assert!(lessons().contains("pytest -q!") && page.agent.system_prompt.contains("pytest -q!"));
        page.key(Key::Char('u'));

        // Moved to every project; a change made since is not undone over.
        page.key(Key::Char('s'));
        let all = everywhere(page.agent);
        assert!(!lessons().contains("pytest") && std::fs::read_to_string(&all).unwrap().contains("pytest -q"));
        std::fs::write(&all, "changed by hand").unwrap();
        page.key(Key::Char('u'));
        assert_eq!(std::fs::read_to_string(&all).unwrap(), "changed by hand");

        // A note goes with its line in the index; a file is never deleted.
        page.at = page.items.iter().position(|i| i.text == "Release steps").unwrap();
        page.key(Key::Char('d'));
        assert!(!notes.join("release.md").exists());
        assert_eq!(std::fs::read_to_string(notes.join("INDEX.md")).unwrap(), "- other\n");
        page.key(Key::Char('u'));
        assert!(notes.join("release.md").exists());
        page.at = page.items.iter().position(|i| i.section == FILES).unwrap();
        page.key(Key::Char('d'));
        assert!(notes.join("INDEX.md").exists());

        for width in [40, 60, 100] {
            assert!(page.rows(width, 24).iter().all(|r| theme::visible_width(r) <= width), "{width}");
        }
        assert!(page.done.is_empty() || page.done == ["Now holds everywhere"], "{:?}", page.done);
    }
}
