//! A screen of its own for an agent (`meccha_desk::own`), and which one each
//! session works on. An agent opens one when it wants to; from then on all
//! its calls of `Computer` go there, until it closes it, goes back or ends.
//! Where there is none it is told so, and no call that was meant for it
//! lands on the person's screen instead.

use super::computer::pick;
use super::ToolOutcome;
use meccha_desk::{hands, own, Backend};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

pub const ACTION: &str = "screen";

enum On {
    /// By its name; whether the calls go there now.
    Own(String, bool),
    /// It is gone or never was, and the agent has not read that yet: why.
    Gone(String),
}

static ALL: Mutex<Option<HashMap<String, On>>> = Mutex::new(None);

fn all() -> MutexGuard<'static, Option<HashMap<String, On>>> {
    ALL.lock().unwrap_or_else(|p| p.into_inner())
}

fn set(session: &str, on: Option<On>) {
    let mut all = all();
    let all = all.get_or_insert_with(HashMap::new);
    match on {
        Some(on) => drop(all.insert(session.into(), on)),
        None => drop(all.remove(session)),
    }
}

pub fn is(input: &Value) -> bool {
    input.get("action").and_then(Value::as_str).is_some_and(|a| a.trim().eq_ignore_ascii_case(ACTION))
}

/// The screen of its own this session works on now.
fn own_of(session: &str) -> Option<String> {
    match all().as_ref()?.get(session)? {
        On::Own(id, true) => Some(id.clone()),
        _ => None,
    }
}

/// Whether this agent has one.
pub fn has(session: &str) -> bool {
    matches!(all().as_ref().and_then(|a| a.get(session)), Some(On::Own(..)))
}

/// Where a call of this session goes.
pub fn place(session: &str, input: &Value) -> Result<Backend, String> {
    if input.get("backend").and_then(Value::as_str).is_some_and(|b| b != "auto") || input.get("display").is_some() {
        return pick(input);
    }
    if let Some(On::Gone(why)) = all().as_ref().and_then(|a| a.get(session)) {
        return Err(format!("Nothing was done: this was meant for a screen of your own. {why}"));
    }
    match own_of(session) {
        Some(id) if own::is_open(&id) => Ok(Backend::Own(id)),
        Some(id) => {
            own::close(&id);
            let why = format!("It has ended by itself, with what ran there. {NOW}");
            let told = format!("Nothing was done: this was meant for your own screen. {why}");
            set(session, Some(On::Gone(why)));
            Err(told)
        }
        None => pick(input),
    }
}

const NOW: &str = "From your next reply on you work on the person's desktop, as without one; {\"action\":\"screen\",\"do\":\"own\"} opens a new one";

/// The agent is asked again: it has read what it was told.
pub fn has_read(session: &str) {
    if let Some(all) = all().as_mut() {
        all.retain(|s, on| s != session || !matches!(on, On::Gone(_)));
    }
}

enum Wish {
    Own,
    Shared,
    Close,
}

fn wish(input: &Value) -> Result<Wish, String> {
    match input.get("do").and_then(Value::as_str).unwrap_or("own").trim().to_lowercase().as_str() {
        "own" | "open" | "new" => Ok(Wish::Own),
        "shared" | "theirs" | "leave" | "back" => Ok(Wish::Shared),
        "close" | "end" => Ok(Wish::Close),
        other => Err(format!("screen has no \"{other}\": own opens or takes up a screen of your own, shared goes back to the person's desktop, close ends it with all that runs there")),
    }
}

pub fn label(input: &Value) -> String {
    match wish(input) {
        Ok(Wish::Shared) => "Go back to your desktop",
        Ok(Wish::Close) => "Close its own screen",
        _ => "Open a screen of its own",
    }
    .into()
}

pub async fn run(session: &str, input: &Value) -> ToolOutcome {
    let wish = match wish(input) {
        Ok(w) => w,
        Err(e) => return ToolOutcome::err(e),
    };
    let had = match all().as_ref().and_then(|a| a.get(session)) {
        Some(On::Own(id, _)) => Some(id.clone()),
        _ => None,
    };
    let said = match (wish, had) {
        (Wish::Own, had) => {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            let again = had.is_some();
            let id = had.unwrap_or_else(|| format!("screen {}", COUNT.fetch_add(1, Ordering::Relaxed) + 1));
            let (it, known) = (id.clone(), again && own::is_open(&id));
            let opened = tokio::task::spawn_blocking(move || own::open(&it)).await.unwrap_or_else(|e| Err(e.to_string()));
            match opened {
                Ok(told) => {
                    set(session, Some(On::Own(id, true)));
                    if known { "You work on your own screen again, as you left it.".into() } else { format!("You work on a screen of your own now, and so do all your next actions. It is empty: open starts programs there. {told}") }
                }
                Err(why) => {
                    set(session, Some(On::Gone(format!("None could be opened: {why}. {NOW}"))));
                    return ToolOutcome::err(format!("There is no screen of your own: {why}. Nothing was opened, and what follows in this reply is not done. From your next reply on you work on the person's desktop, as before"));
                }
            }
        }
        (Wish::Shared, Some(id)) => {
            set(session, Some(On::Own(id, false)));
            "You work on the person's desktop again. Your own screen stays as it is: {\"do\":\"own\"} goes back to it, {\"do\":\"close\"} ends it.".into()
        }
        (Wish::Close, Some(id)) => {
            let _ = tokio::task::spawn_blocking(move || own::close(&id)).await;
            set(session, None);
            "Your own screen is closed, and what ran there has ended. You work on the person's desktop now.".into()
        }
        (_, None) => "You have no screen of your own: you work on the person's desktop.".to_string(),
    };
    ToolOutcome { output: said, is_error: false, image: None }
}

/// Said before what such a call answers: the two are easily taken for each
/// other, also long after the screen was opened.
pub fn mark(backend: &Backend, input: &Value) -> &'static str {
    if matches!(backend, Backend::Own(_)) && (hands::only_looks(input) || hands::action(input) == "open") { "On your own screen:\n" } else { "" }
}

/// A session goes on under another name.
pub fn carry_over(from: &str, to: &str) {
    if let Some(all) = all().as_mut().filter(|_| from != to) {
        if let Some(on) = all.remove(from) {
            all.insert(to.into(), on);
        }
    }
}

/// A helper has ended: its screen ends with it. One that is taken up once
/// more is told.
pub fn leave(session: &str) {
    let mut all = all();
    let Some(on) = all.as_mut().and_then(|a| a.get_mut(session)) else { return };
    if let On::Own(id, _) = on {
        let id = id.clone();
        *on = On::Gone(format!("It ended when your work did, with what ran there. {NOW}"));
        // Its programs may take a moment to end.
        std::thread::spawn(move || own::close(&id));
    }
}

/// A session is over.
pub fn forget(session: &str) {
    let on = all().as_mut().and_then(|a| a.remove(session));
    if let Some(On::Own(id, _)) = on {
        own::close(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_goes_where_it_was_meant_or_nowhere() {
        let click = json!({"action": "click", "target": "Save"});
        let there = json!({"action": "click", "target": "Save", "backend": "x11", "display": ":7"});
        // One that is not open any more.
        set("s-gone", Some(On::Own("nobody opened this".into(), true)));
        let why = place("s-gone", &click).unwrap_err();
        assert!(why.starts_with("Nothing was done") && why.contains("ended by itself"), "{why}");
        // The rest of that reply was meant for it too.
        assert!(place("s-gone", &click).unwrap_err().starts_with("Nothing was done"));
        assert_eq!(place("s-gone", &there), Ok(Backend::X11(":7".into())), "a place that is named is that one");
        // Another agent is not concerned.
        assert!(!matches!(place("s-other", &click), Err(e) if e.contains("your own")));
        has_read("s-other");
        assert!(place("s-gone", &click).is_err());
        has_read("s-gone");
        assert!(!matches!(place("s-gone", &click), Err(e) if e.contains("your own")), "then it works as without one");
    }

    #[test]
    fn a_helper_that_is_taken_up_again_is_told_that_its_screen_ended() {
        set("h-over", Some(On::Own("nobody opened this either".into(), true)));
        assert!(has("h-over"));
        leave("h-over");
        assert!(!has("h-over"));
        let why = place("h-over", &json!({"action": "state"})).unwrap_err();
        assert!(why.contains("ended when your work did"), "{why}");
        forget("h-over");
        // One that went on on the person's desktop is not held up.
        set("h-shared", Some(On::Own("nor this".into(), false)));
        assert!(!matches!(place("h-shared", &json!({"action": "state"})), Err(e) if e.contains("your own")));
        forget("h-shared");
    }

    #[test]
    fn a_session_that_goes_on_keeps_it() {
        set("from", Some(On::Own("kept".into(), true)));
        carry_over("from", "to");
        assert_eq!((own_of("from"), own_of("to")), (None, Some("kept".into())));
        forget("to");
    }

    #[tokio::test]
    async fn what_it_is_not_known_for_is_said() {
        let r = run("s-odd", &json!({"action": "screen", "do": "paint"})).await;
        assert!(r.is_error && r.output.contains("own opens"), "{}", r.output);
        let r = run("s-odd", &json!({"action": "screen", "do": "close"})).await;
        assert!(!r.is_error && r.output.contains("no screen of your own"), "{}", r.output);
        assert!(is(&json!({"action": "Screen"})) && !is(&json!({"action": "screenshot"})));
    }

    /// Where the system has none.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn where_there_is_none_the_agent_is_told() {
        let r = run("s-mac", &json!({"action": "screen", "do": "own"})).await;
        assert!(r.is_error && r.output.contains("macOS has no second screen") && r.output.contains("Nothing was opened"), "{}", r.output);
        assert!(place("s-mac", &json!({"action": "state"})).is_err());
        has_read("s-mac");
        assert_eq!(place("s-mac", &json!({"action": "state"})), Ok(Backend::MacOs));
    }
}
