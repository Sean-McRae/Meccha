//! Self-evolution helpers: durable lessons and turning experience into skills.

use crate::provider::{ChatRequest, Message};
use crate::runtime::Runtime;
use crate::sessions::transcript_for_summary;
use crate::tools::truncate_text;
use anyhow::{anyhow, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lesson {
    pub lesson: String,
    pub created_at: String,
}

pub fn lessons_path(cwd: &Path) -> PathBuf {
    cwd.join(".meccha/lessons.jsonl")
}

pub fn skills_root(cwd: &Path) -> PathBuf {
    cwd.join(".meccha/skills")
}

/// Append a durable lesson. It is loaded into future sessions' memory.
pub fn record_lesson(cwd: &Path, lesson: &str) -> Result<Lesson> {
    let lesson = lesson.trim();
    if lesson.is_empty() {
        return Err(anyhow!("lesson must not be empty"));
    }
    let path = lessons_path(cwd);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let entry = Lesson {
        lesson: lesson.to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{}", serde_json::to_string(&entry)?)?;
    crate::context::exclude_private_dir_from_git(cwd);
    Ok(entry)
}

/// Remove one lesson (matched by text and time) from the lessons file.
/// Returns false when it was not there.
pub fn remove_lesson(cwd: &Path, lesson: &Lesson) -> Result<bool> {
    let path = lessons_path(cwd);
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(false);
    };
    let mut removed = false;
    let mut kept = String::new();
    for line in text.lines() {
        let matches = !removed
            && serde_json::from_str::<Lesson>(line)
                .map(|l| l.lesson == lesson.lesson && l.created_at == lesson.created_at)
                .unwrap_or(false);
        if matches {
            removed = true;
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    if removed {
        fs::write(&path, kept)?;
    }
    Ok(removed)
}

pub fn load_lessons(cwd: &Path) -> Vec<Lesson> {
    let path = lessons_path(cwd);
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<Lesson>(line).ok())
        .collect()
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

pub fn save_skill(cwd: &Path, name: &str, markdown: &str) -> Result<PathBuf> {
    let name = sanitize_skill_name(name);
    if name.is_empty() {
        return Err(anyhow!("skill name is empty after sanitizing"));
    }
    let dir = skills_root(cwd).join(&name);
    fs::create_dir_all(&dir).with_context(|| format!("creating skill directory {}", dir.display()))?;
    let path = dir.join("SKILL.md");
    fs::write(&path, format!("{}\n", markdown.trim())).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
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
    }

    #[test]
    fn sanitizes_skill_names() {
        assert_eq!(sanitize_skill_name("My Cool Skill!"), "my-cool-skill");
        assert_eq!(sanitize_skill_name("---"), "");
    }
}
