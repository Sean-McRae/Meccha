//! What the user chose for a background mission when they started it. The
//! daemon seals it into the record once it has checked who asked, so a
//! record edited later, or written by an agent, chooses nothing.

use crate::daemon::mission::MissionRecord;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    /// Bypass mode.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    bypass: String,
    /// Commands in the project run without asking.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    commands: String,
    /// Full autonomy in programs and the browser.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    autonomy: String,
}

impl Chosen {
    pub fn is_empty(&self) -> bool {
        self.bypass.is_empty() && self.commands.is_empty() && self.autonomy.is_empty()
    }
}

fn text(state_dir: &Path, id: &str) -> String {
    format!("{}\0{id}", crate::talk::auth::binding(state_dir))
}

/// Record the user's own choices (a submit the daemon checked).
pub fn seal(record: &mut MissionRecord, state_dir: &Path, bypass: bool, commands: bool, autonomy: bool) {
    let text = text(state_dir, &record.id);
    let mac = |what: &str, on: bool| on.then(|| crate::talk::auth::seal(what, &text)).flatten().unwrap_or_default();
    record.chosen = Chosen { bypass: mac("mission-bypass", bypass), commands: mac("mission-commands", commands), autonomy: mac("mission-autonomy", autonomy) };
}

pub fn bypass(record: &MissionRecord, state_dir: &Path) -> bool {
    !record.chosen.bypass.is_empty() && crate::talk::auth::sealed("mission-bypass", &text(state_dir, &record.id), &record.chosen.bypass)
}

pub fn autonomy(record: &MissionRecord, state_dir: &Path) -> bool {
    !record.chosen.autonomy.is_empty() && crate::talk::auth::sealed("mission-autonomy", &text(state_dir, &record.id), &record.chosen.autonomy)
}

pub fn commands(record: &MissionRecord, state_dir: &Path) -> bool {
    !record.chosen.commands.is_empty() && crate::talk::auth::sealed("mission-commands", &text(state_dir, &record.id), &record.chosen.commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::mission::MissionSpec;

    #[test]
    fn a_records_choices_count_only_for_that_record_and_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let record = || MissionRecord::new(&MissionSpec { goal: "g".into(), cwd: dir.path().into(), permission_mode: Some(crate::config::PermissionMode::BypassPermissions), ..Default::default() });
        let mut mine = record();
        assert!(!bypass(&mine, dir.path()), "asking for bypass is not the user choosing it");
        seal(&mut mine, dir.path(), true, false, false);
        let saved: MissionRecord = serde_json::from_str(&serde_json::to_string(&mine).unwrap()).unwrap();
        assert!(bypass(&saved, dir.path()) && !commands(&saved, dir.path()));
        // Copied into another record, or moved to the other choice.
        let mut other = record();
        other.chosen = mine.chosen.clone();
        assert!(!bypass(&other, dir.path()));
        let mut moved = mine.clone();
        moved.chosen = Chosen { commands: mine.chosen.bypass.clone(), autonomy: mine.chosen.bypass.clone(), ..Default::default() };
        assert!(!commands(&moved, dir.path()) && !autonomy(&moved, dir.path()));
        seal(&mut mine, dir.path(), false, false, true);
        assert!(autonomy(&mine, dir.path()) && !bypass(&mine, dir.path()));
    }
}
