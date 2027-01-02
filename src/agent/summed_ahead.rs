//! The summary of the older part of the history, written beside the work.
//! Begun only when the room is used up, it keeps the work waiting for as long
//! as the model writes, and that is minutes in a long job, again and again.
//! Where the provider answers two things at once it is asked for a little
//! earlier, and is there when it is needed.

use super::*;
use crate::compaction as cmp;
use crate::rules::Named;
use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use tokio::task::JoinHandle;

/// How much of the room is used when the summary is begun, in percent.
const BEGUN_AT: usize = 85;
/// In a smaller window one step is about as long as what is left by then.
const LEAST_WINDOW: usize = 48_000;

/// What a summary is written from.
pub(super) struct Older {
    /// The history with what was cleared since the last summary put back.
    pub whole: Vec<Message>,
    pub cleared: HashMap<String, String>,
    pub transcript: String,
    pub state_block: String,
    /// The most characters it may have.
    pub budget: usize,
    /// How many of the person's messages nobody has looked through yet for
    /// what goes on holding, and the question about them.
    pub unread: usize,
    pub rules: Option<String>,
}

/// A summary that is being written beside the work.
pub(super) struct SummedAhead {
    /// It tells of the messages before this one.
    pub split: usize,
    /// Those messages, as they were.
    of: u64,
    /// What was unread, and the rules that were known, when it was asked for.
    asked: (usize, Vec<String>),
    task: JoinHandle<(std::result::Result<String, String>, Named)>,
}

impl Drop for SummedAhead {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn mark(messages: &[Message]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for message in messages {
        serde_json::to_string(message).unwrap_or_default().hash(&mut hasher);
    }
    hasher.finish()
}

impl SummedAhead {
    /// Whether it still tells of what stands before its end, and what came
    /// since can stay as it is, where `kept` tokens are to.
    pub fn fits(&self, messages: &[Message], kept: usize) -> bool {
        messages.get(self.split).is_some_and(|m| m.role == "assistant")
            && messages[self.split..].iter().map(cmp::approx_tokens).sum::<usize>() <= kept * 3 / 2
            && mark(&messages[..self.split]) == self.of
    }

    /// The summary, once it is written; `None` when it came to nothing. What
    /// it names of the person's rules counts only while `asked` is the same.
    pub async fn summary(mut self, asked: &(usize, Vec<String>)) -> Option<(String, Named)> {
        let (text, named) = (&mut self.task).await.ok()?;
        Some((text.ok()?, if self.asked == *asked { named } else { Named::default() }))
    }
}

impl Agent {
    /// Tokens of half the window, of what every request holds beside the
    /// history, and of what stays word for word behind a summary.
    /// The person's words, the notes and the ledger come before it: in a
    /// small window they leave it less, so that half stays for the work.
    pub(super) fn room_behind_a_summary(&self) -> (usize, usize, usize) {
        let context_window = self.window().max(8_000);
        let ratio = self.runtime.provider.models.token_ratio(&self.model).max(0.5);
        let half = (context_window / 2).min(self.compacts_at() * 2 / 3);
        let half = (half as f64 / ratio) as usize;
        let always = (self.effective_system_prompt().len() + json_len(&self.tool_definitions()) + self.live_state_text().len()) / 4;
        let carried = self.messages.iter().find(|m| cmp::is_summary(m)).map_or(0, |m| cmp::carried_chars(&m.text()) / 4);
        (half, always, half.saturating_sub(always + carried).clamp(context_window / 16, context_window / 5))
    }

    /// What the summary of the first `split` messages is written from.
    pub(super) fn older(&self, split: usize) -> Older {
        let context_window = self.window().max(8_000);
        let ratio = self.runtime.provider.models.token_ratio(&self.model).max(0.5);
        let prefix = &self.messages[..split];
        // As much as one request takes beside its instruction and the answer.
        let room = (context_window * 9 / 10).saturating_sub(6_500) as f64 * 4.0 / ratio;
        let max_chars = (room as usize).clamp(6_000, 600_000);
        // What was cleared since the last summary is put back for this one.
        let cleared = self.history_log().map(|log| cmp::cleared_in(prefix, |id| crate::memory::history::result_of(&log, id))).unwrap_or_default();
        let whole = cmp::uncleared(&self.messages, &cleared);
        let transcript = cmp::transcript(&whole, split, max_chars);
        let state = self.seen_state();
        let state_block = state.prompt_block_without(&self.facts_aside(&state));
        let budget = cmp::summary_char_budget(estimate_tokens("", prefix) * 4).min(cmp::notes_room(context_window, ratio) / 4);
        let register = &self.state.rules;
        let unread = if self.depth == 0 && crate::rules::enabled(&self.runtime.app_config) { register.unread_in(&cmp::Said::in_messages(prefix).requests) } else { 0 };
        let rules = (unread > 0).then(|| register.question());
        Older { whole, cleared, transcript, state_block, budget, unread, rules }
    }

    pub(super) fn known_rules(&self) -> Vec<String> {
        self.state.rules.all().into_iter().map(|rule| rule.text).collect()
    }

    /// Have the summary written beside the work when it will be needed soon:
    /// `used` of the `most` tokens are, after which the history is summed up.
    pub(super) fn sum_up_ahead(&mut self, used: usize, most: usize) {
        let window = self.window();
        let provider = &self.runtime.provider;
        if self.summed_ahead.is_some()
            || window < LEAST_WINDOW
            || used < most * BEGUN_AT / 100
            // Beside the work it has to cost the work nothing, neither the
            // answer nor the reading.
            || !provider.at_once(&self.model)
            || provider.models.slot_for(&self.model, crate::models::Lane::SideShared).is_some()
            // A hook may have something to say before.
            || self.runtime.hooks.has("PreCompact")
            || estimate_tokens("", &self.messages) <= window / 8
            // Clearing old outputs will be enough.
            || self.trimmed(window).is_some()
        {
            return;
        }
        // What comes until then stays word for word too: together they are as
        // much as a summary leaves otherwise.
        let ratio = self.runtime.provider.models.token_ratio(&self.model).max(0.5);
        let coming = (most.saturating_sub(used) as f64 / ratio) as usize;
        let split = cmp::tail_start(&self.messages, self.room_behind_a_summary().2.saturating_sub(coming));
        if split <= 1 {
            return;
        }
        let older = self.older(split);
        let own = self.beside();
        let asked = (older.unread, self.known_rules());
        let of = mark(&self.messages[..split]);
        let task = tokio::spawn(async move {
            let mut named = Named::default();
            let text = own.summarize_prefix(split, &older, false, &mut named).await;
            (text, named)
        });
        self.summed_ahead = Some(SummedAhead { split, of, asked, task });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    fn a_step(agent: &mut Agent, i: usize) {
        let id = format!("t{i}");
        agent.messages.push(Message::assistant_blocks(vec![Block::ToolUse { id: id.clone(), name: "Bash".into(), input: json!({"command": format!("cat part{i}")}) }]));
        agent.messages.push(Message::user_blocks(vec![Block::ToolResult { tool_use_id: id, content: format!("part {i}: {}", "data ".repeat(800)), is_error: false }]));
    }

    /// Works until the history is summed up. Gives how many summaries the
    /// model wrote for it, and the agent.
    async fn until_summed_up(server: &MockServer, dir: &Path, changed: bool) -> (usize, Agent) {
        let written = || server.summaries.load(Ordering::SeqCst);
        let mut runtime = crate::tools::tests::test_runtime(dir, &server.url, 100_000, usize::MAX);
        // Old outputs stay until they are summed up.
        Arc::get_mut(&mut runtime).expect("fresh runtime").loaded.settings.memory = crate::memory::MemorySettings {
            mask_min_free_tokens: Some(usize::MAX / 8),
            consolidate_at_compaction: Some(false),
            ..Default::default()
        };
        let mut agent = Agent::build(runtime.clone(), runtime.permissions.clone(), Arc::new(AppState::default()), None, "ahead".into(), dir.join(".meccha-test/ahead"), vec![Message::user_text("Survey the repository.")], Arc::new(crate::ui::DenyPrompter), false, 0, usize::MAX, "You are a test agent.".to_string(), "test".to_string(), None, Vec::new());
        let mut i = 0;
        while agent.summed_ahead.is_none() {
            a_step(&mut agent, i);
            i += 1;
            assert!(i < 500, "never begun");
            agent.maybe_compact(&None).await.unwrap();
        }
        // There is room left, and nothing was taken out.
        assert!(agent.estimate_request_tokens() <= agent.compacts_at());
        assert_eq!(agent.messages.len(), 1 + 2 * i);
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while written() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("nobody asked for it");
        if changed {
            agent.messages[0] = Message::user_text("Survey the other repository.");
        }
        while !cmp::is_summary(&agent.messages[0]) {
            a_step(&mut agent, i);
            i += 1;
            assert!(i < 1_000, "never summed up");
            agent.maybe_compact(&None).await.unwrap();
        }
        // What came since stands behind it, whole.
        assert_eq!(agent.messages[1].role, "assistant");
        assert!(serde_json::to_string(agent.messages.last().unwrap()).unwrap().contains(&format!("part {}: data", i - 1)));
        assert!(agent.summed_ahead.is_none());
        (written(), agent)
    }

    #[tokio::test]
    async fn the_summary_is_written_beside_the_work_and_there_when_it_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        let (written, agent) = until_summed_up(&server, dir.path(), false).await;
        assert_eq!(written, 1);
        let summary = agent.messages[0].text();
        assert!(summary.contains("Mock summary of earlier work.") && summary.contains("Survey the repository."), "{summary}");
        assert!(agent.estimate_request_tokens() < agent.compacts_at() * 3 / 4);
    }

    #[tokio::test]
    async fn a_summary_of_what_no_longer_stands_there_is_written_anew() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![Reply::Text("ok".into())]).await;
        let (written, agent) = until_summed_up(&server, dir.path(), true).await;
        assert_eq!(written, 2);
        assert!(agent.messages[0].text().contains("Survey the other repository."));
    }
}
