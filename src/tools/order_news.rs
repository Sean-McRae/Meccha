//! What an order tells while the agent thinks or does something else.
//!
//! An order ([`meccha_desk::order`]) runs on between the agent's calls, on the
//! desktop and in a page. What it tells, that a round is over and that it has
//! ended may not wait for the next look: it goes to the agent's inbox and is
//! read at once ([`super::registry::cuts_in`]).

use super::registry;
use crate::pilot::order::PAGE;
use meccha_desk::hands::{on_events, Event};
use std::sync::{Arc, Mutex, Once};

/// What was told and not read yet.
static WAITS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

const SOURCE: &str = "your order";

/// From the first order on.
pub fn follow() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| on_events(note));
}

fn note(e: &Event) {
    WAITS.lock().unwrap_or_else(|p| p.into_inner()).push(e.clone());
    let session = e.session.clone();
    let body: registry::Body = Arc::new(move || read(&session));
    // That it looked away for long is nothing to break off a thought for.
    registry::post_live(&e.session, SOURCE, !(e.over && e.what.starts_with("you had not looked")), &body);
}

fn read(session: &str) -> String {
    let mut all = WAITS.lock().unwrap_or_else(|p| p.into_inner());
    let (own, rest): (Vec<Event>, Vec<Event>) = std::mem::take(&mut *all).into_iter().partition(|e| e.session == session);
    *all = rest;
    own.iter().map(|e| format!("The order \"{}\" in {}{} {}", e.order, e.program, if e.over { " has ended:" } else { " tells:" }, e.what)).collect::<Vec<_>>().join("\n")
}

/// The agent has read it in the answer to a call: all of it where that was
/// `play`, else that an order had `ended`. `page`: of the one in a page, not
/// on the desktop.
pub fn was_read(session: &str, page: bool, ended: bool) {
    let mut all = WAITS.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|e| e.session != session || ended && !e.over || (e.program == PAGE) != page);
    let none = !all.iter().any(|e| e.session == session);
    drop(all);
    if none {
        registry::drop_live(session, SOURCE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(session: &str, program: &str, what: &str, over: bool) -> Event {
        Event { session: session.into(), program: program.into(), order: "jump".into(), what: what.into(), over }
    }

    #[test]
    fn what_an_order_tells_comes_at_once_and_once() {
        let (a, b) = ("order-news-a", "order-news-b");
        note(&event(a, "the page", "all that moved stands still", false));
        assert!(registry::urgent(a) && !registry::urgent(b));
        let got = registry::take_notices(a).join("\n");
        assert!(got.contains("The order \"jump\" in the page tells: all that moved stands still"), "{got}");
        assert!(!registry::has_notices(a));
        // The answer of the call that looks at it says it already.
        note(&event(a, "the page", "a round is over", false));
        note(&event(a, "Paint", "a new window came up", true));
        was_read(a, true, false);
        let got = registry::take_notices(a).join("\n");
        assert!(got.contains("in Paint has ended: a new window") && !got.contains("a round is over"), "{got}");
        note(&event(b, "Paint", "the window is gone", true));
        was_read(b, false, true);
        assert!(!registry::has_notices(b));
        // No thought is broken off for what the agent did itself.
        note(&event(b, "Paint", "you had not looked for 30 s", true));
        assert!(!registry::urgent(b) && registry::has_notices(b));
        registry::take_notices(b);
    }
}
