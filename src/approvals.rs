//! The user's approval habits: how often each permission rule was asked and
//! approved this session, so `/permissions` can show `Approved most` and
//! turn a rule the user always approves into a project allow rule. With
//! approval rates over 90%, prompts stop meaning anything; showing the fact
//! is the cure, not auto-approval.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Habit {
    /// The rule an "allow, don't ask again" would add (`Bash(cargo bench:*)`).
    pub rule: String,
    pub asked: u32,
    pub approved: u32,
}

static HABITS: Mutex<Vec<Habit>> = Mutex::new(Vec::new());

/// A permission dialog for `rule` was answered.
pub fn record(rule: &str, approved: bool) {
    if rule.trim().is_empty() {
        return;
    }
    let mut habits = HABITS.lock().unwrap_or_else(|p| p.into_inner());
    let index = match habits.iter().position(|h| h.rule == rule) {
        Some(i) => i,
        None => {
            habits.push(Habit { rule: rule.to_string(), asked: 0, approved: 0 });
            habits.len() - 1
        }
    };
    habits[index].asked += 1;
    if approved {
        habits[index].approved += 1;
    }
}

/// Rules approved at least twice, most approved first.
pub fn approved_most() -> Vec<Habit> {
    let mut habits: Vec<Habit> = HABITS.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|h| h.approved >= 2).cloned().collect();
    habits.sort_by(|a, b| b.approved.cmp(&a.approved).then(a.rule.cmp(&b.rule)));
    habits
}

/// `approved 23 of 23`.
pub fn describe(habit: &Habit) -> String {
    format!("approved {} of {}", habit.approved, habit.asked)
}

/// Add `rule` to `permissions.allow` in the project's
/// `.meccha/settings.local.json` (created when missing; other keys kept).
pub fn allow_in_project(cwd: &Path, rule: &str) -> anyhow::Result<PathBuf> {
    if crate::incognito::on() {
        return allow_for_the_person(&crate::config::config_dir(), rule);
    }
    allow_in(cwd.join(".meccha"), "settings.local.json", rule)
}

/// The same in the person's own settings: where a rule counts that no folder
/// may bring along (`permissions::persons_rule`).
pub fn allow_for_the_person(config_dir: &Path, rule: &str) -> anyhow::Result<PathBuf> {
    allow_in(config_dir.to_path_buf(), "settings.json", rule)
}

fn allow_in(dir: PathBuf, file: &str, rule: &str) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(file);
    let mut value: serde_json::Value = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", path.display()))?,
        Err(_) => serde_json::json!({}),
    };
    let object = value.as_object_mut().ok_or_else(|| anyhow::anyhow!("{} is not a JSON object", path.display()))?;
    let permissions = object.entry("permissions").or_insert_with(|| serde_json::json!({}));
    let permissions = permissions.as_object_mut().ok_or_else(|| anyhow::anyhow!("permissions is not an object"))?;
    let allow = permissions.entry("allow").or_insert_with(|| serde_json::json!([]));
    let allow = allow.as_array_mut().ok_or_else(|| anyhow::anyhow!("permissions.allow is not a list"))?;
    if !allow.iter().any(|r| r.as_str() == Some(rule)) {
        allow.push(serde_json::Value::String(rule.to_string()));
    }
    std::fs::write(&path, serde_json::to_string_pretty(&value)? + "\n")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn habits_count_and_rules_land_in_the_project() {
        record("Bash(approvals-test:*)", true);
        record("Bash(approvals-test:*)", true);
        record("Bash(approvals-test:*)", false);
        let habit = approved_most().into_iter().find(|h| h.rule == "Bash(approvals-test:*)").unwrap();
        assert_eq!(describe(&habit), "approved 2 of 3");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".meccha")).unwrap();
        std::fs::write(dir.path().join(".meccha/settings.local.json"), r#"{"model": "x", "permissions": {"deny": ["Bash(rm:*)"]}}"#).unwrap();
        let path = allow_in_project(dir.path(), "Bash(cargo bench:*)").unwrap();
        allow_in_project(dir.path(), "Bash(cargo bench:*)").unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved["permissions"]["allow"], serde_json::json!(["Bash(cargo bench:*)"]));
        assert_eq!(saved["permissions"]["deny"], serde_json::json!(["Bash(rm:*)"]));
        assert_eq!(saved["model"], "x");
        let own = allow_for_the_person(dir.path(), "Computer(delete:Mail)").unwrap();
        assert!(own.ends_with("settings.json") && std::fs::read_to_string(own).unwrap().contains("Computer(delete:Mail)"));
    }
}
