//! What is done and only looked at any more.
//!
//! An agent that has made what was asked for seldom sees that it has. Each
//! check is small and sounds right, a third way to work out the same figure
//! too, and nobody tells it that somebody waits for just this. From outside
//! it can be seen: something was made, nothing was changed since, and every
//! step after that only read or ran. So it is told once, and again when it
//! has gone on for twice as long. Whether it is done is its own judgement:
//! a check that found a fault, or a part that is missing, goes on.
//!
//! Large work is checked for longer: the word comes once the checking has
//! taken a good part of what the making did, be that five steps or weeks.

use super::*;

/// Steps after the last change until the first word: one to run it, one to
/// look at what came out, and one more.
const STEPS: usize = 3;
/// And this part of the steps the work took before.
const PART: usize = 6;

/// What makes or changes something.
const MAKES: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit", "ApplyPatch", "Generate", "Paint"];
/// What reads, runs, weighs or notes down. Acting on a page or in a program is
/// work of its own, and so is reading up on the web.
const CHECKS: &[&str] = &["Bash", "BashOutput", "Read", "Grep", "Glob", "Compare", "Watch", "AgentWait", "Tell", "TodoWrite", "FieldNotes", "Memory", "MemorySearch"];

/// How many steps in a row only checked what was made before them: none when
/// nothing was made, or when something else came after it.
pub(super) fn checked_only(messages: &[Message]) -> usize {
    let mut steps = 0;
    for message in messages.iter().rev().filter(|m| m.role == "assistant") {
        let calls: Vec<&str> = message.content.iter().filter_map(|b| if let Block::ToolUse { name, .. } = b { Some(name.as_str()) } else { None }).collect();
        if calls.iter().any(|name| MAKES.contains(name)) {
            return steps;
        }
        if calls.iter().any(|name| !CHECKS.contains(name)) {
            return 0;
        }
        steps += usize::from(!calls.is_empty());
    }
    0
}

/// After so many steps of checking the word is due, where `all` were made.
fn due(checking: usize, all: usize) -> usize {
    STEPS.max(all.saturating_sub(checking) / PART)
}

impl Agent {
    /// The word to one whose work has stood for a while.
    /// `all`: the steps of this request so far.
    pub(super) fn it_stands(&mut self, turn_start: usize, all: usize) -> Option<String> {
        let steps = checked_only(&self.messages[turn_start.min(self.messages.len())..]);
        if steps < self.stood {
            self.stood = 0;
        }
        // Parts on its own list, a command that still runs and others at
        // work say by themselves that it is not over; a mission has its gate.
        if steps < due(steps, all).max(self.stood * 2)
            || crate::again::left_out("stands")
            || self.todos_open()
            || self.state.mission.lock().unwrap().as_ref().is_some_and(|m| m.is_live())
            || self.state.background.lock().unwrap().values().any(|task| task.status.lock().unwrap().as_str() == "running")
        {
            return None;
        }
        self.stood = steps;
        Some(format!("<it_stands>\nWhat you made has not changed for {steps} steps; since then it was only read, run and checked. Is all there that was asked for, and did nothing you saw speak against it? Then it is done: give your answer now, it is being waited for, and one more way to show the same adds nothing. Would nothing so far have shown it if it were wrong? Then make the one check that would. If something did speak against it, mend just that; if a part is missing, go on with that part.\n</it_stands>"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock_server::{MockServer, Reply};

    fn step(names: &[&str]) -> Message {
        Message { role: "assistant".into(), content: names.iter().map(|name| Block::ToolUse { id: String::new(), name: name.to_string(), input: json!({}) }).collect(), ..Message::user_text("") }
    }

    #[test]
    fn only_steps_that_check_what_was_made_count() {
        let of = |steps: &[&[&str]]| checked_only(&steps.iter().map(|s| step(s)).collect::<Vec<_>>());
        assert_eq!(of(&[&["Write"], &["Bash"], &["Read", "Read"], &[], &["Bash"]]), 3);
        assert_eq!(of(&[&["Bash"], &["Read"], &["Bash"]]), 0, "nothing was made");
        assert_eq!(of(&[&["Write"], &["Bash"], &["Edit", "Bash"], &["Bash"]]), 1);
        assert_eq!(of(&[&["Write"], &["Bash"], &["WebFetch"], &["Bash"], &["Bash"]]), 0, "it reads up on something");
        assert_eq!(of(&[&["Write"], &["Computer"], &["Computer"], &["Computer"]]), 0, "it plays");
    }

    #[test]
    fn large_work_is_checked_for_longer() {
        assert_eq!([(3, 4), (3, 21), (3, 33), (20, 200), (30, 3_030)].map(|(checking, all)| due(checking, all)), [3, 3, 5, 30, 500]);
    }

    /// Told after three steps and after six, not at each; who hears it can
    /// go on.
    #[tokio::test]
    async fn who_only_checks_any_more_is_told_that_it_stands() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start(vec![]).await;
        let mut asked = 0;
        *server.router.lock().unwrap() = Some(Box::new(move |_: &Value| {
            asked += 1;
            Some(match asked {
                1 => Reply::Tool { name: "Write".into(), input: json!({"file_path": "sums.txt", "content": "42\n"}) },
                2..=8 => Reply::Tool { name: "Bash".into(), input: json!({"command": format!("echo look {asked}")}) },
                _ => Reply::Text("It is 42.".into()),
            })
        }));
        let mut agent = crate::agent::tests::mock_agent(dir.path(), &server.url, 200_000);
        let turn = agent.run_turn("add it up into sums.txt", &None).await;
        assert!(turn.result.contains("42"), "{}", turn.result);
        let told: Vec<String> = agent.messages.iter().map(|m| m.text()).filter(|t| t.contains("<it_stands>")).collect();
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[0].contains("for 3 steps") && told[1].contains("for 6 steps"), "{told:?}");
    }
}
