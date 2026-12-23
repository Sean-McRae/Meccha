//! Notifications for the human: a question is waiting, an action is held,
//! decisions were made while they were away.
//!
//! One entry point, [`notify`]. The default rings the terminal bell when
//! stderr is a terminal. The daemon (or anything else) can add a handler
//! with [`set_handler`] for desktop notifications, WSL toasts or a hook
//! command; handlers run after the bell.

use std::io::{IsTerminal, Write};
use std::sync::{Mutex, OnceLock};

/// What happened: `question`, `held`, `decision`.
pub type Handler = Box<dyn Fn(&str, &str) + Send + Sync>;

fn handlers() -> &'static Mutex<Vec<Handler>> {
    static HANDLERS: OnceLock<Mutex<Vec<Handler>>> = OnceLock::new();
    HANDLERS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Add a notification handler (called with `kind` and `text`).
pub fn set_handler(handler: Handler) {
    handlers().lock().unwrap().push(handler);
}

/// Tell the human something needs them.
pub fn notify(kind: &str, text: &str) {
    if !cfg!(test) && std::io::stderr().is_terminal() {
        let mut err = std::io::stderr();
        let _ = err.write_all(b"\x07");
        let _ = err.flush();
    }
    for handler in handlers().lock().unwrap().iter() {
        handler(kind, text);
    }
}
