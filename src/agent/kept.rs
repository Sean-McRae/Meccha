//! What a request holds beside the conversation, kept with the session. A
//! server reuses its work on a prompt only up to the first changed byte, and
//! a session taken up again a moment later used to begin with other bytes:
//! what was said of the live state was gone, tools loaded meanwhile were
//! called another way, and old results were cleared as if the server had
//! forgotten all. Measured: 41 to 136 s for each start, five in 100 minutes.

use super::live_state::LiveState;
use crate::models::Lane;
use crate::provider::ChatRequest;
use std::collections::BTreeSet;
use std::hash::{Hash as _, Hasher as _};

const FILE: &str = "sent.json";

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Kept {
    /// The system prompt and the tools, as a number.
    head: u64,
    live: LiveState,
    loaded: BTreeSet<String>,
    listed: BTreeSet<String>,
    late: Option<BTreeSet<String>>,
    note: Option<String>,
    /// What the pictures have cost so far and how the way was measured (see
    /// `Agent::weigh_older_pictures`).
    carried: f64,
    waited_for: Option<f64>,
    reading: Option<f64>,
}

/// What the file says, in short.
#[derive(Default, PartialEq)]
pub struct Saved {
    head: u64,
    told: (usize, usize),
    loaded: usize,
    listed: usize,
    late: Option<usize>,
    /// In steps, so that not every request writes.
    carried: usize,
    reading: bool,
}

fn head(system: &str, tools: &[crate::provider::ToolDef]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (system, serde_json::to_string(tools).unwrap_or_default()).hash(&mut hasher);
    hasher.finish()
}

impl super::Agent {
    /// Called with every request that goes out; writes only what changed.
    pub(super) fn save_kept(&mut self, request: &ChatRequest) {
        if self.session.is_none() {
            return;
        }
        let head = head(&request.system, &request.tools);
        let loaded: BTreeSet<String> = self.state.loaded_tools.lock().unwrap().iter().cloned().collect();
        let saved = Saved { head, told: self.live.count_and_last(), loaded: loaded.len(), listed: self.listed_tools.len(), late: self.late_listed.as_ref().map(|l| l.len()), carried: self.carried as usize / 10, reading: self.reading_speed().is_some() };
        if saved == self.kept {
            return;
        }
        let kept = Kept {
            head,
            live: self.live.marked(&self.messages),
            loaded,
            listed: self.listed_tools.iter().cloned().collect(),
            late: self.late_listed.as_ref().map(|l| l.iter().cloned().collect()),
            note: self.agent_tool_note.get().cloned(),
            carried: self.carried,
            waited_for: Some(self.late),
            reading: self.reading_speed().or(self.read_before),
        };
        // Without it the next start reads everything anew, no more.
        if serde_json::to_vec(&kept).is_ok_and(|text| crate::durable::write_atomic(&self.session_dir.join(FILE), &text, Some(0o600)).is_ok()) {
            self.kept = saved;
        }
    }

    pub(super) fn restore_kept(&mut self) {
        self.live.forget();
        self.kept = Saved::default();
        (self.carried, self.late, self.read_before) = (0.0, 1.0, None);
        let Some(kept) = std::fs::read(self.session_dir.join(FILE)).ok().and_then(|text| serde_json::from_slice::<Kept>(&text).ok()) else { return };
        self.live = kept.live.restored(&self.messages);
        self.state.loaded_tools.lock().unwrap().extend(kept.loaded);
        self.listed_tools = kept.listed.into_iter().collect();
        self.late_listed = kept.late.map(|l| l.into_iter().collect());
        if let Some(note) = kept.note {
            let _ = self.agent_tool_note.set(note);
        }
        self.kept.head = kept.head;
        (self.carried, self.read_before) = (kept.carried, kept.reading);
        self.late = kept.waited_for.unwrap_or(1.0);
    }

    /// Whether the server had this conversation's last request so short a
    /// time ago, with the same beginning.
    pub(super) fn sent_lately(&self, within: std::time::Duration) -> bool {
        let ago = crate::models::calls::last(&self.session_dir.join(crate::models::calls::FILE), if self.depth == 0 { Lane::Main } else { Lane::Agent }).and_then(|at| (chrono::Utc::now() - at).to_std().ok());
        ago.is_some_and(|ago| ago < within) && self.kept.head == head(&self.effective_system_prompt(), &self.tool_definitions())
    }
}
