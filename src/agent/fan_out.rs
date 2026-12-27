//! Which agents work right now, across every session of this process, and
//! whether one more started by a subagent gets anything done. Any agent may
//! hand out as much as it likes: what finds no free model slot queues, and
//! who waits for its helpers lends them its own. A subagent that hands on
//! its own task only makes everybody wait: it hears so and does it itself.

use crate::tools::SubagentRecord;
use std::sync::Mutex;

struct Live {
    id: String,
    brief: String,
}

static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());

/// An agent at work; it ends when this is dropped.
pub struct Working(String);

impl Drop for Working {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(at) = live.iter().position(|a| a.id == self.0) {
            live.remove(at);
        }
    }
}

/// Whether this is a helper that is not at work any more.
pub fn is_done(id: &str) -> bool {
    id.contains("-sub-") && !LIVE.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|a| a.id == id)
}

/// `child` works somewhere below `parent` (an id starts with its parent's).
fn below(child: &str, parent: &str) -> bool {
    child.strip_prefix(parent).is_some_and(|rest| rest.starts_with("-sub-"))
}

/// How many in a row may hand on what they were given without having done
/// anything themselves. There is no limit to how deep helpers go; work that
/// only travels down has nobody doing it.
const IN_A_ROW: usize = 3;

pub const PASSED_ALONG: &str = "Not started: you and the agents above you have each only handed this work on, and nobody has begun it. Begin it yourself; once you have done a part, you can hand on others.";

/// Whether `id` and those above it only started agents so far.
pub fn passed_along(all: &[SubagentRecord], id: &str) -> bool {
    let mut at = all.iter().find(|r| r.id == id);
    for _ in 0..IN_A_ROW {
        let Some(record) = at else { return false };
        // Each start is one tool call of its own.
        if record.tool_calls > all.iter().filter(|r| r.parent_id == record.id).count() + 1 {
            return false;
        }
        at = all.iter().find(|r| r.id == record.parent_id);
    }
    true
}

/// Count agent `id` with its `brief` in. `Err` tells `parent`, itself a
/// subagent when `nested`, why the agent is not started.
pub fn enter(parent: &str, nested: bool, id: &str, brief: &str) -> Result<Working, String> {
    let brief = brief.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    if nested {
        if live.iter().any(|a| (a.id == parent || below(parent, &a.id)) && a.brief == brief) {
            return Err("Not started: this is the very task you were given, and handing it on does not get it done. Do it yourself; hand on only a smaller part that stands on its own.".into());
        }
    }
    live.push(Live { id: id.to_string(), brief });
    Ok(Working(id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_go_as_deep_as_the_work_does_but_somebody_does_it() {
        // (tool calls made) for each agent of a chain; the last one asks.
        let asks = |calls: &[usize]| {
            let id = |n: usize| format!("root{}", "-sub-x".repeat(n));
            let all: Vec<SubagentRecord> = calls
                .iter()
                .enumerate()
                .map(|(i, n)| SubagentRecord { id: id(i + 1), parent_id: id(i), tool_calls: *n, ..Default::default() })
                .collect();
            passed_along(&all, &id(calls.len()))
        };
        // The call that asks is counted too.
        assert!(asks(&[1, 1, 1]) && asks(&[9, 1, 1, 1]));
        assert!(!asks(&[1, 1]), "a coordinator may hand on to a coordinator");
        // Whoever looked at the work first may hand parts of it on, at any depth.
        assert!(!asks(&[1, 1, 4]) && !asks(&[1, 5, 1]) && !asks(&[3, 3, 3, 3, 3, 3, 3, 3]));
    }

    #[test]
    fn a_subagent_hands_on_as_much_as_it_likes_but_not_its_own_task() {
        let root = format!("fan{}", uuid::Uuid::new_v4().simple());
        let id = |path: &str| path.split('.').fold(root.clone(), |id, part| if part.is_empty() { id } else { format!("{id}-sub-{part}") });
        let first: Vec<_> = (0..5).map(|i| enter(&root, false, &id(&i.to_string()), &format!("part {i}")).unwrap()).collect();
        // One of them hands its task on, word for word: no.
        let told = enter(&id("0"), true, &id("0.0"), "part  0\n").err().unwrap();
        assert!(told.contains("the very task you were given"), "{told}");
        // Parts of it, however many work already: yes.
        let below = enter(&id("0"), true, &id("0.0"), "a piece of part 0").unwrap();
        assert!(enter(&id("0"), true, &id("0.1"), "another piece").is_ok());
        // Nor may the piece hand the whole back down.
        assert!(enter(&id("0.0"), true, &id("0.0.0"), "part 0").is_err());
        assert!(!is_done(&id("0.0")) && !is_done(&root), "at work, and the main agent always counts as there");
        drop((first, below));
        assert!(is_done(&id("0.0")));
    }
}
