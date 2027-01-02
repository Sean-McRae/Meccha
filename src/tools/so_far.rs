//! What a call that takes long has done so far: a line for the person who
//! waits, and what is handed back when it is stopped on the way.

use super::{AppState, ToolContext};
use crate::agent::AgentEvent;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// How often the line is renewed.
const EVERY: Duration = Duration::from_millis(250);

/// What a call that was cut short leaves.
#[derive(Default)]
pub struct Cut {
    pub text: String,
    pub picture: Option<PathBuf>,
}

type Hand = Box<dyn FnOnce() -> Cut + Send>;

/// How the call that runs now would hand back what it has.
#[derive(Default)]
pub struct SoFar(Mutex<Option<Hand>>);

impl SoFar {
    fn set(&self, hand: Option<Hand>) {
        *self.0.lock().unwrap() = hand;
    }

    /// What the call that was cut short had, once.
    pub fn take(&self) -> Option<Cut> {
        let hand = self.0.lock().unwrap().take()?;
        Some(hand())
    }
}

struct Going {
    state: Arc<AppState>,
    tx: Option<UnboundedSender<AgentEvent>>,
    call: String,
    session: String,
    said: Mutex<Option<Instant>>,
}

tokio::task_local! {
    static GOING: Going;
}

/// Run a call that may say how far it is. What it would hand back is dropped
/// when it ends, and stays when it is dropped itself.
pub async fn watched<T>(ctx: &ToolContext, work: impl Future<Output = T>) -> T {
    ctx.state.so_far.set(None);
    let going = Going { state: ctx.state.clone(), tx: ctx.event_tx.clone(), call: ctx.call.clone(), session: ctx.session_id.clone(), said: Mutex::default() };
    let out = GOING.scope(going, work).await;
    ctx.state.so_far.set(None);
    out
}

/// From inside such a call: what it hands back if it is stopped from here on.
pub fn hands_back(hand: impl FnOnce() -> Cut + Send + 'static) {
    let _ = GOING.try_with(|g| g.state.so_far.set(Some(Box::new(hand))));
}

/// From inside such a call: its next step is about to be done. A film shows
/// what came of each.
pub fn acts() {
    let _ = GOING.try_with(|g| super::record::acts(&g.session));
}

/// From inside such a call: how far it is, for the person who waits.
pub fn says(line: impl FnOnce() -> String) {
    let _ = GOING.try_with(|g| {
        let mut said = g.said.lock().unwrap();
        if said.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        *said = Some(Instant::now());
        if let Some(tx) = &g.tx {
            let _ = tx.send(AgentEvent::ToolProgress { call: g.call.clone(), tail: vec![line()] });
        }
    });
}
