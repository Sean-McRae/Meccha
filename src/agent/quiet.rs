//! Helpers nobody has heard of for a while.
//!
//! A helper may work for hours, and one that hangs looks the same from
//! outside, except that nothing comes from it any more. Whoever waits for it
//! is told after a while without any sign, and decides: wait on, do that part
//! itself, or stop it. Nothing is stopped by itself.

use crate::tools::AppState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

/// How long there may be no sign of any of them.
pub(super) fn limit() -> Duration {
    static LIMIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| Duration::from_secs(std::env::var("MECCHA_HELPER_QUIET").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|secs| *secs > 0).unwrap_or(600)))
}

/// Which of these a helper belongs to: itself, or the one among them that
/// started it or whoever started it. With thousands it is looked up, not
/// compared with each: all others wait while the records are read.
fn of_whom<'a>(id: &str, helpers: &HashSet<&'a str>) -> Option<&'a str> {
    helpers.get(id).copied().or_else(|| id.match_indices("-sub-").find_map(|(at, _)| helpers.get(&id[..at]).copied()))
}

/// For each of them a number that differs whenever it, or one it started,
/// did, said or thought something.
fn signs_of_each<'a>(state: &AppState, helpers: impl Iterator<Item = &'a str>) -> BTreeMap<&'a str, u64> {
    let helpers: HashSet<&str> = helpers.collect();
    let mut signs: BTreeMap<&str, u64> = helpers.iter().map(|id| (*id, 0)).collect();
    let records = state.subagents.lock().unwrap_or_else(|p| p.into_inner());
    for r in records.iter() {
        if let Some(sign) = of_whom(&r.id, &helpers).and_then(|id| signs.get_mut(id)) {
            *sign = crate::again::hash((*sign, &r.id, &r.status, r.turns, r.tool_calls, r.thinking.len(), r.report.len(), r.entries.len(), r.entries.last().map_or(0, |e| e.text.len())));
        }
    }
    signs
}

/// Differs whenever one of them did, said or thought something.
pub(super) fn signs(state: &AppState, helpers: &[String]) -> u64 {
    crate::again::hash(signs_of_each(state, helpers.iter().map(String::as_str)))
}

/// Resolves once none of them gave a sign for `limit`.
pub(super) async fn none_for(state: &AppState, helpers: &[String], limit: Duration) {
    let mut last = (signs(state, helpers), tokio::time::Instant::now());
    loop {
        tokio::time::sleep((limit / 20).clamp(Duration::from_millis(20), Duration::from_secs(5))).await;
        let now = signs(state, helpers);
        if now != last.0 {
            last = (now, tokio::time::Instant::now());
        } else if last.1.elapsed() >= limit {
            return;
        }
    }
}

/// Whether the silence of all of them was told, and none gave a sign since.
/// An answer after that is the agent's decision to go without them.
pub(super) fn told(state: &AppState, helpers: &[String]) -> bool {
    let silent = state.silent.lock().unwrap_or_else(|p| p.into_inner()).clone();
    helpers.iter().all(|id| silent.contains_key(id)) && signs_of_each(state, helpers.iter().map(String::as_str)).iter().all(|(id, sign)| silent.get(*id) == Some(sign))
}

/// What whoever waits for them is told, by whichever way; it is remembered.
pub(super) fn text(state: &AppState, helpers: &[(String, String)], limit: Duration) -> String {
    let last = signs_of_each(state, helpers.iter().map(|(id, _)| id.as_str()));
    state.silent.lock().unwrap_or_else(|p| p.into_inner()).extend(last.into_iter().map(|(id, sign)| (id.to_string(), sign)));
    let records = state.subagents.lock().unwrap_or_else(|p| p.into_inner());
    let steps: HashMap<&str, _> = records.iter().map(|r| (r.id.as_str(), r.tool_calls)).collect();
    let lines: Vec<String> = helpers
        .iter()
        .map(|(id, what)| {
            let steps = steps.get(id.as_str()).copied().unwrap_or(0);
            format!("- {id} ({what}): {steps} step{} so far", if steps == 1 { "" } else { "s" })
        })
        .collect();
    format!(
        "No sign for {} from the helper{} you wait for:\n{}\nIt may be thinking about something long, or it hangs. You decide: go on with other work or do that part yourself (its report still arrives by itself when it comes; when you end your turn now, nobody waits for it), wait on with AgentWait, or end it with TaskStop(task_id) and begin it anew.",
        crate::clock::say(limit),
        if helpers.len() == 1 { "" } else { "s" },
        lines.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_helper_that_gives_signs_is_waited_for_and_a_silent_one_is_told() {
        let state = std::sync::Arc::new(AppState::default());
        let record = |id: &str| crate::tools::SubagentRecord { id: id.into(), status: "running".into(), ..Default::default() };
        state.subagents.lock().unwrap().extend([record("s-sub-1"), record("s-sub-1-sub-2"), record("s-sub-10")]);
        let mine = ["s-sub-1".to_string()];
        let limit = Duration::from_millis(400);
        // Its own helper works for it.
        let works = state.clone();
        let busy = tokio::spawn(async move {
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                works.subagents.lock().unwrap()[1].tool_calls += 1;
            }
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                works.subagents.lock().unwrap()[2].tool_calls += 1;
            }
        });
        let began = std::time::Instant::now();
        tokio::time::timeout(Duration::from_secs(20), none_for(&state, &mine, limit)).await.expect("a silent one is told");
        assert!(began.elapsed() >= Duration::from_millis(1_500), "{:?}", began.elapsed());
        busy.abort();
        let said = text(&state, &[("s-sub-1".into(), "look".into())], Duration::from_secs(600));
        assert!(said.contains("s-sub-1 (look): 0 steps so far") && said.contains("TaskStop"), "{said}");
        // Thousands are looked through in no time: whoever works waits for it.
        let many: Vec<String> = (0..5_000).map(|n| format!("t-sub-{n}")).collect();
        state.subagents.lock().unwrap().extend(many.iter().map(|id| record(id)));
        let began = std::time::Instant::now();
        let before = signs(&state, &many);
        state.subagents.lock().unwrap().last_mut().unwrap().tool_calls += 1;
        assert!(signs(&state, &many) != before && !told(&state, &many));
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        // Told once, it is known until the helper gives a sign again.
        assert!(told(&state, &mine) && !told(&state, &["s-sub-1".into(), "s-sub-10".into()]));
        state.subagents.lock().unwrap()[1].tool_calls += 1;
        assert!(!told(&state, &mine));
    }
}
