//! Helpers nobody has heard of for a while.
//!
//! A helper may work for hours, and one that hangs looks the same from
//! outside, except that nothing comes from it any more. Whoever waits for it
//! is told after a while without any sign, and decides: wait on, do that part
//! itself, or stop it. Nothing is stopped by itself.

use crate::tools::AppState;
use std::time::Duration;

/// How long there may be no sign of any of them.
pub(super) fn limit() -> Duration {
    static LIMIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| Duration::from_secs(std::env::var("MECCHA_HELPER_QUIET").ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|secs| *secs > 0).unwrap_or(600)))
}

/// These and the helpers they started themselves.
fn is_of(id: &str, helpers: &[String]) -> bool {
    helpers.iter().any(|h| id.strip_prefix(h.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with("-sub-")))
}

/// Differs whenever one of them did, said or thought something.
pub(super) fn signs(state: &AppState, helpers: &[String]) -> u64 {
    let records = state.subagents.lock().unwrap_or_else(|p| p.into_inner());
    let seen: Vec<_> = records.iter().filter(|r| is_of(&r.id, helpers)).map(|r| (r.id.clone(), r.status.clone(), r.turns, r.tool_calls, r.thinking.len(), r.report.len(), r.entries.len(), r.entries.last().map_or(0, |e| e.text.len()))).collect();
    crate::again::hash(seen)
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
    helpers.iter().all(|id| silent.get(id) == Some(&signs(state, std::slice::from_ref(id))))
}

/// What whoever waits for them is told, by whichever way; it is remembered.
pub(super) fn text(state: &AppState, helpers: &[(String, String)], limit: Duration) -> String {
    for (id, _) in helpers {
        let last = signs(state, std::slice::from_ref(id));
        state.silent.lock().unwrap_or_else(|p| p.into_inner()).insert(id.clone(), last);
    }
    let records = state.subagents.lock().unwrap_or_else(|p| p.into_inner());
    let lines: Vec<String> = helpers
        .iter()
        .map(|(id, what)| {
            let steps = records.iter().find(|r| r.id == *id).map_or(0, |r| r.tool_calls);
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
        // Told once, it is known until the helper gives a sign again.
        assert!(told(&state, &mine) && !told(&state, &["s-sub-1".into(), "s-sub-10".into()]));
        state.subagents.lock().unwrap()[1].tool_calls += 1;
        assert!(!told(&state, &mine));
    }
}
