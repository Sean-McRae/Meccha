//! Self-evolution helpers: durable lessons and turning experience into skills.

use crate::provider::{ChatRequest, Message};
use crate::runtime::Runtime;
use crate::sessions::transcript_for_summary;
use crate::tools::truncate_text;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lesson {
    pub lesson: String,
    /// When it was recorded (RFC 3339; day precision for migrated rows).
    pub created_at: String,
}

/// The legacy lessons file. Lessons now live in typed memory
/// ([`feedback_path`]); an old file is migrated on first use.
pub fn lessons_path(cwd: &Path) -> PathBuf {
    cwd.join(".meccha/lessons.jsonl")
}

/// The user's lessons: a `type: feedback` note in project memory. It loads
/// through the memory view (newest `memory.viewFeedback` rows, under the
/// index cap), is searchable, and is an ordinary file to edit.
pub fn feedback_path(cwd: &Path) -> PathBuf {
    crate::memory::project_root(cwd).join("notes/feedback.md")
}

pub fn skills_root(cwd: &Path) -> PathBuf {
    if crate::incognito::on() {
        return crate::config::config_dir().join("skills");
    }
    cwd.join(".meccha/skills")
}

pub(crate) const FEEDBACK_HEADER: &str = "---\ndescription: Lessons the user gave (# or /learn); follow unless the user overrides them\ntype: feedback\n---\n# Lessons from the user\n\n";

/// One lesson row: `- text (YYYY-MM-DD)`.
fn lesson_row(lesson: &Lesson) -> String {
    let day = lesson.created_at.get(..10).unwrap_or("");
    let text = lesson.lesson.replace('\n', " ");
    if day.is_empty() { format!("- {text}\n") } else { format!("- {text} ({day})\n") }
}

pub(crate) fn parse_row(line: &str) -> Option<Lesson> {
    let row = line.trim().strip_prefix("- ")?.trim();
    if row.is_empty() {
        return None;
    }
    let dated = row.len() > 12 && row.ends_with(')') && row.as_bytes()[row.len() - 12] == b'(' && chrono::NaiveDate::parse_from_str(&row[row.len() - 11..row.len() - 1], "%Y-%m-%d").is_ok();
    Some(if dated {
        Lesson { lesson: row[..row.len() - 12].trim_end().to_string(), created_at: format!("{}T00:00:00Z", &row[row.len() - 11..row.len() - 1]) }
    } else {
        Lesson { lesson: row.to_string(), created_at: String::new() }
    })
}

fn append_rows(cwd: &Path, rows: &str) -> Result<()> {
    append_rows_to(&feedback_path(cwd), rows)?;
    crate::context::exclude_private_dir_from_git(cwd);
    Ok(())
}

/// Add a lesson as it is, with its day, to the feedback note at `path`:
/// a project's, or the user's own for every project.
pub fn add_lesson_at(path: &Path, lesson: &Lesson) -> Result<()> {
    append_rows_to(path, &lesson_row(lesson))
}

fn append_rows_to(path: &Path, rows: &str) -> Result<()> {
    crate::memory::clear::barred(path)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut text = if existing.trim().is_empty() { FEEDBACK_HEADER.to_string() } else { existing };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(rows);
    fs::write(path, text)?;
    Ok(())
}

/// Move lessons from the legacy `.meccha/lessons.jsonl` into the feedback
/// note, once: the old file is kept with Meccha's notes. Returns
/// how many moved.
pub fn migrate_lessons(cwd: &Path) -> Result<usize> {
    // An incognito session would take them along when it goes.
    if crate::incognito::on() {
        return Ok(0);
    }
    let legacy = lessons_path(cwd);
    let Ok(text) = fs::read_to_string(&legacy) else {
        return Ok(0);
    };
    // A committed file is the repository's: moving it would change a tracked
    // file and make its lessons read as this user's.
    if crate::security::gitcfg::carried(&legacy) {
        return Ok(0);
    }
    let have = load_feedback(cwd);
    let mut rows = String::new();
    let mut moved = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let lesson = serde_json::from_str::<Lesson>(line).unwrap_or_else(|_| Lesson { lesson: line.to_string(), created_at: String::new() });
        if lesson.lesson.trim().is_empty() || have.iter().any(|h| h.lesson == lesson.lesson.trim()) {
            continue;
        }
        rows.push_str(&lesson_row(&Lesson { lesson: lesson.lesson.trim().to_string(), ..lesson }));
        moved += 1;
    }
    if moved > 0 {
        append_rows(cwd, &rows)?;
    }
    crate::memory::own::bring(&legacy, &crate::memory::own::dir(cwd).join("lessons.jsonl.migrated"))?;
    let _ = fs::remove_dir(cwd.join(".meccha"));
    Ok(moved)
}

fn load_feedback(cwd: &Path) -> Vec<Lesson> {
    feedback_rows(cwd).into_iter().map(|(_, lesson)| lesson).collect()
}

/// The lessons with their row as the memory view shows it (without `- `).
pub fn feedback_rows(cwd: &Path) -> Vec<(String, Lesson)> {
    feedback_rows_at(&feedback_path(cwd))
}

/// [`feedback_rows`] of the feedback note at `path`.
pub fn feedback_rows_at(path: &Path) -> Vec<(String, Lesson)> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let (_, body) = crate::memory::notes::parse_frontmatter(&text);
    body.lines().filter_map(|line| Some((line.trim().strip_prefix("- ")?.to_string(), parse_row(line)?))).collect()
}

/// Record a durable lesson. It loads into future sessions' memory view.
pub fn record_lesson(cwd: &Path, lesson: &str) -> Result<Lesson> {
    record_lesson_in(cwd, lesson, "memory-lessons", &crate::memory::SessionMemory::default())
}

/// [`record_lesson`] from a running session: the lesson's source is an event
/// in that session's log.
pub fn record_lesson_in(cwd: &Path, lesson: &str, session: &str, mem: &crate::memory::SessionMemory) -> Result<Lesson> {
    let lesson = lesson.trim();
    if lesson.is_empty() {
        return Err(anyhow!("lesson must not be empty"));
    }
    let _ = migrate_lessons(cwd);
    let entry = Lesson { lesson: lesson.replace('\n', " "), created_at: chrono::Utc::now().to_rfc3339() };
    append_rows(cwd, &lesson_row(&entry))?;
    let id = crate::memory::credit::lesson_id(&entry.lesson);
    let mut event = crate::memory::episodes::Event::new("lesson", format!("the user recorded {id} (# or /learn)"));
    event.data = serde_json::json!({"entry": id});
    crate::memory::episodes::append_at(&crate::memory::project_root(cwd), session, mem, event);
    Ok(entry)
}

/// Remove one lesson (matched by text and day) from the feedback note.
/// Returns false when it was not there.
pub fn remove_lesson(cwd: &Path, lesson: &Lesson) -> Result<bool> {
    replace_lesson_at(&feedback_path(cwd), lesson, None)
}

/// Put `new` in the place of `lesson` in the feedback note at `path`, or
/// with `None` take it out. False when it was not there.
pub fn replace_lesson_at(path: &Path, lesson: &Lesson, new: Option<&Lesson>) -> Result<bool> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(false);
    };
    let day = |l: &Lesson| l.created_at.get(..10).unwrap_or("").to_string();
    let mut found = false;
    let mut kept = String::new();
    for line in text.lines() {
        if !found && parse_row(line).is_some_and(|l| l.lesson == lesson.lesson && day(&l) == day(lesson)) {
            found = true;
            kept.push_str(&new.map(lesson_row).unwrap_or_default());
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if found {
        crate::memory::clear::barred(path)?;
        fs::write(path, kept)?;
    }
    Ok(found)
}

/// The user's lessons, oldest first (migrating a legacy file first).
pub fn load_lessons(cwd: &Path) -> Vec<Lesson> {
    let _ = migrate_lessons(cwd);
    load_feedback(cwd)
}

pub fn sanitize_skill_name(raw: &str) -> String {
    let mut name: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    name.trim_matches('-').chars().take(48).collect()
}

fn extract_skill_name(markdown: &str) -> Option<String> {
    let normalized = markdown.replace("\r\n", "\n");
    if !normalized.starts_with("---\n") {
        return None;
    }
    let rest = &normalized[4..];
    let end = rest.find("\n---")?;
    for line in rest[..end].lines() {
        if let Some(value) = line.strip_prefix("name:") {
            let name = value.trim().trim_matches('"').trim_matches('\'');
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Ask the model to turn a session's experience into a reusable skill.
/// Returns `(skill_name, markdown)`; the caller decides whether to save it.
pub async fn propose_skill(
    runtime: &Runtime,
    messages: &[Message],
    requested_name: Option<&str>,
) -> Result<(String, String)> {
    if messages.len() < 2 {
        return Err(anyhow!(
            "not enough conversation to learn from yet; complete a task first"
        ));
    }
    let transcript = truncate_text(&transcript_for_summary(messages), 300_000);
    let desired = requested_name
        .map(sanitize_skill_name)
        .filter(|n| !n.is_empty());
    let name_hint = desired
        .as_ref()
        .map(|n| format!("Use exactly this skill name: {n}."))
        .unwrap_or_else(|| "Choose a short kebab-case skill name.".to_string());
    let system = "You turn successful coding-agent experience into reusable skill files. Output ONLY a complete SKILL.md. It must start with YAML frontmatter: ---, name: <kebab-case>, description: <one sentence saying when to use it>, then ---. After frontmatter, write concise, actionable instructions: when to use the skill, numbered workflow steps, pitfalls observed in the session, and how to verify success. Generalize away task-specific names and secrets. Do not wrap the whole file in code fences.";
    let user = format!(
        "{name_hint}\n\nCreate a reusable skill from this session transcript. Focus on the workflow that actually worked and the mistakes or constraints discovered.\n\n{transcript}"
    );
    let request = ChatRequest {
        model: runtime.model.clone(),
        system: system.to_string(),
        messages: vec![Message::user_text(user)],
        tools: vec![],
        max_tokens: runtime.max_tokens.min(3000),
        temperature: None,
    };
    let response = runtime.provider.complete(&request).await?;
    let mut markdown = response.text().trim().to_string();
    // Strip an outer markdown fence if the model added one.
    if markdown.starts_with("```") {
        if let Some(first_newline) = markdown.find('\n') {
            let inner = &markdown[first_newline + 1..];
            if let Some(end) = inner.rfind("```") {
                markdown = inner[..end].trim().to_string();
            }
        }
    }
    if !markdown.starts_with("---") {
        let name = desired.clone().unwrap_or_else(|| "learned-skill".to_string());
        markdown = format!(
            "---\nname: {name}\ndescription: Reusable workflow learned from a completed task.\n---\n\n{markdown}"
        );
    }
    let extracted = extract_skill_name(&markdown);
    let final_name = desired
        .or_else(|| extracted.clone().map(|n| sanitize_skill_name(&n)))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "learned-skill".to_string());
    // Make sure the frontmatter name matches the chosen directory name.
    if extracted.as_deref() != Some(final_name.as_str()) {
        let normalized = markdown.replace("\r\n", "\n");
        if normalized.starts_with("---\n") {
            if let Some(end) = normalized[4..].find("\n---") {
                let yaml = &normalized[4..4 + end];
                let body = &normalized[4 + end + 4..];
                let mut new_yaml = String::new();
                let mut replaced = false;
                for line in yaml.lines() {
                    if line.trim_start().starts_with("name:") {
                        new_yaml.push_str(&format!("name: {final_name}\n"));
                        replaced = true;
                    } else {
                        new_yaml.push_str(line);
                        new_yaml.push('\n');
                    }
                }
                if !replaced {
                    new_yaml = format!("name: {final_name}\n{new_yaml}");
                }
                markdown = format!("---\n{new_yaml}---\n{body}");
            }
        }
    }
    Ok((final_name, markdown))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn records_and_loads_lessons() {
        let dir = tempdir().unwrap();
        record_lesson(dir.path(), "Run cargo check before tests.").unwrap();
        let lessons = load_lessons(dir.path());
        assert_eq!(lessons.len(), 1);
        assert!(lessons[0].lesson.contains("cargo check"));
        let note = fs::read_to_string(feedback_path(dir.path())).unwrap();
        assert!(note.contains("type: feedback") && note.contains("- Run cargo check before tests. (20"), "{note}");
        assert!(remove_lesson(dir.path(), &lessons[0]).unwrap());
        assert!(load_lessons(dir.path()).is_empty());
    }

    #[test]
    fn legacy_lessons_move_into_typed_memory_and_load_through_the_view() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        fs::create_dir_all(cwd.join(".meccha")).unwrap();
        let rows: String = (0..40).map(|i| format!("{{\"lesson\":\"lesson number {i}\",\"created_at\":\"2026-11-{:02}T10:00:00Z\"}}\n", i % 28 + 1)).collect();
        fs::write(lessons_path(cwd), rows).unwrap();
        assert_eq!(migrate_lessons(cwd).unwrap(), 40);
        assert!(!lessons_path(cwd).exists() && crate::memory::own::dir(cwd).join("lessons.jsonl.migrated").exists());
        assert_eq!(migrate_lessons(cwd).unwrap(), 0, "once");
        let lessons = load_lessons(cwd);
        assert_eq!(lessons.len(), 40);
        assert_eq!(lessons[3].created_at, "2026-11-04T00:00:00Z");
        // All of them load: the first ones are often the most basic rules.
        let limits = crate::memory::MemorySettings::default().limits();
        let view = crate::memory::view::render(&crate::memory::project_root(cwd), crate::memory::Scope::Project, &limits, chrono::Utc::now()).unwrap();
        assert!((0..40).all(|i| view.contains(&format!("- lesson number {i} ("))) && !view.contains("older lessons"), "{view}");
        // Past a limit the oldest wait on disk, and the view says so.
        let limits = crate::memory::MemorySettings { view_feedback: Some(30), ..Default::default() }.limits();
        let view = crate::memory::view::render(&crate::memory::project_root(cwd), crate::memory::Scope::Project, &limits, chrono::Utc::now()).unwrap();
        assert!(view.contains("### Lessons from the user (notes/feedback.md"), "{view}");
        assert!(view.contains("- lesson number 39 (2026-11-12)") && !view.contains("- lesson number 9 ("), "newest {} only: {view}", limits.view_feedback);
        assert!(view.contains("… 10 older lessons"), "{view}");
        assert!(!view.contains("Notes not in the index"), "the feedback note is not listed again: {view}");
    }

    #[test]
    fn sanitizes_skill_names() {
        assert_eq!(sanitize_skill_name("My Cool Skill!"), "my-cool-skill");
        assert_eq!(sanitize_skill_name("---"), "");
    }
}
