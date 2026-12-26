//! Which agents work right now, across every session of this process, and
//! whether one more started by a subagent would help. A person's agent may
//! hand out as much as it likes: what finds no free model slot queues. A
//! subagent that hands on its own task, or adds to a queue, only makes
//! everybody wait: it hears so and does that part itself.

use std::sync::Mutex;

struct Live {
    id: String,
    brief: String,
    /// Its parent stands still until it is done.
    awaited: bool,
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

/// `child` works somewhere below `parent` (an id starts with its parent's).
fn below(child: &str, parent: &str) -> bool {
    child.strip_prefix(parent).is_some_and(|rest| rest.starts_with("-sub-"))
}

/// Count agent `id` with its `brief` in. `Err` tells `parent`, itself a
/// subagent when `nested`, why the agent is not started.
pub fn enter(parent: &str, nested: bool, id: &str, brief: &str, awaited: bool, slots: usize) -> Result<Working, String> {
    let brief = brief.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut live = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    if nested {
        if live.iter().any(|a| (a.id == parent || below(parent, &a.id)) && a.brief == brief) {
            return Err("Not started: this is the very task you were given, and handing it on does not get it done. Do it yourself; hand on only a smaller part that stands on its own.".into());
        }
        // The first one its parent waits for works in the parent's own slot.
        let in_its_place = awaited && !live.iter().any(|a| below(&a.id, parent));
        let waiting = |a: &Live| live.iter().any(|b| b.awaited && below(&b.id, &a.id));
        let at_work = live.iter().filter(|a| !waiting(a)).count();
        if !in_its_place && at_work >= slots {
            return Err(format!(
                "Not started: every model slot is taken ({slots} at once), so this agent would only wait for one. Do this part yourself as well, as part of your own task."
            ));
        }
    }
    live.push(Live { id: id.to_string(), brief, awaited });
    Ok(Working(id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_hands_on_only_what_can_start_and_is_not_its_own_task() {
        let root = format!("fan{}", uuid::Uuid::new_v4().simple());
        let id = |path: &str| path.split('.').fold(root.clone(), |id, part| if part.is_empty() { id } else { format!("{id}-sub-{part}") });
        // The person's agent hands out more than there are slots.
        let first: Vec<_> = (0..5).map(|i| enter(&root, false, &id(&i.to_string()), &format!("part {i}"), true, 2).unwrap()).collect();
        // One of them hands its task on, word for word: no.
        let told = enter(&id("0"), true, &id("0.0"), "part  0\n", true, 2).err().unwrap();
        assert!(told.contains("the very task you were given"), "{told}");
        // A part of it, which works in its place: yes. One beside that: no.
        let below = enter(&id("0"), true, &id("0.0"), "a piece of part 0", true, 2).unwrap();
        assert!(enter(&id("0"), true, &id("0.1"), "another piece", true, 2).err().unwrap().contains("every model slot is taken"));
        // Nor may the piece hand the whole back down.
        assert!(enter(&id("0.0"), true, &id("0.0.0"), "part 0", true, 2).is_err());
        drop((first, below));
        // With room, side by side.
        let _own = enter(&root, false, &id("9"), "a wide search", true, usize::MAX).unwrap();
        let _a = enter(&id("9"), true, &id("9.0"), "north", true, usize::MAX).unwrap();
        assert!(enter(&id("9"), true, &id("9.1"), "south", true, usize::MAX).is_ok());
    }
}
