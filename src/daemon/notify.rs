//! Notifications for things that need the human now: questions, held
//! actions, escalations. Channels: a terminal bell in every attached
//! `meccha` (and on the daemon's own terminal when it has one), an optional
//! desktop notification (`notify-send` on Linux; a Windows toast from WSL
//! through a fixed PowerShell script that reads the text from environment
//! variables, so no text is ever spliced into a command), and an optional
//! user hook command from settings (`daemon.notify.command`, run with
//! `MECCHA_NOTIFY_KIND`, `MECCHA_NOTIFY_TITLE`, `MECCHA_NOTIFY_BODY` set).
//!
//! API for the missions layer: [`notify`]`(Kind::Question, title, body)`.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Question,
    HeldAction,
    Escalation,
    MissionDone,
    Warning,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Question => "question",
            Kind::HeldAction => "held_action",
            Kind::Escalation => "escalation",
            Kind::MissionDone => "mission_done",
            Kind::Warning => "warning",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifySettings {
    /// Ring the terminal bell in attached sessions (default on).
    pub bell: Option<bool>,
    /// Desktop notification (default off).
    pub desktop: Option<bool>,
    /// A shell command run for each notification.
    pub command: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Notification {
    pub kind: Kind,
    pub title: String,
    pub body: String,
    pub at: String,
    pub bell: bool,
}

type Listener = Box<dyn Fn(&Notification) + Send + Sync>;

static SETTINGS: Mutex<Option<NotifySettings>> = Mutex::new(None);
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);
static LOG: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
static SILENT: AtomicBool = AtomicBool::new(false);

/// The daemon installs its settings, a listener (forwards to attached
/// clients) and a log file (read by the digest).
pub fn configure(settings: NotifySettings, log: Option<std::path::PathBuf>) {
    *SETTINGS.lock().unwrap_or_else(|p| p.into_inner()) = Some(settings);
    *LOG.lock().unwrap_or_else(|p| p.into_inner()) = log;
}

pub fn set_listener(listener: Listener) {
    *LISTENER.lock().unwrap_or_else(|p| p.into_inner()) = Some(listener);
}

/// Tests: no bell, no desktop, no hook.
pub fn silence_for_tests() {
    SILENT.store(true, Ordering::SeqCst);
}

pub fn notify(kind: Kind, title: &str, body: &str) {
    let settings = SETTINGS.lock().unwrap_or_else(|p| p.into_inner()).clone().unwrap_or_default();
    let note = Notification {
        kind,
        title: title.to_string(),
        body: body.to_string(),
        at: super::now_iso(),
        bell: settings.bell.unwrap_or(true),
    };
    if let Some(path) = LOG.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        let _ = super::append_jsonl_synced(&path, &note);
    }
    if let Some(listener) = LISTENER.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        listener(&note);
    }
    if SILENT.load(Ordering::SeqCst) {
        return;
    }
    let payload = Payload { id: format!("{}:{}", kind.as_str(), note.at), kind: kind.as_str().to_string(), title: title.to_string(), body: body.to_string(), ..Default::default() };
    external(settings.desktop.unwrap_or(false), settings.command.as_deref(), &payload);
}

/// Ring the bell on this process's terminal (attached clients call this).
pub fn ring_bell() {
    use std::io::{IsTerminal as _, Write as _};
    if SILENT.load(Ordering::SeqCst) {
        return;
    }
    let mut err = std::io::stderr();
    if err.is_terminal() {
        let _ = err.write_all(b"\x07");
        let _ = err.flush();
    }
}

pub fn is_wsl() -> bool {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|t| t.to_ascii_lowercase().contains("microsoft"))
        .unwrap_or(false)
}

/// Fixed toast script: the title and body come from environment variables.
const TOAST_SCRIPT: &str = "$t=$env:MECCHA_NOTIFY_TITLE; $b=$env:MECCHA_NOTIFY_BODY; \
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
$x=[Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
$n=$x.GetElementsByTagName('text'); $n.Item(0).AppendChild($x.CreateTextNode($t)) > $null; $n.Item(1).AppendChild($x.CreateTextNode($b)) > $null; \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Meccha').Show([Windows.UI.Notifications.ToastNotification]::new($x))";

fn clip(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').take(max).collect()
}

fn desktop(title: &str, body: &str) {
    let title = clip(title, 120);
    let body = clip(body, 400);
    let mut cmd = if cfg!(windows) || is_wsl() {
        let mut c = std::process::Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-Command", TOAST_SCRIPT]);
        let wslenv = std::env::var("WSLENV").unwrap_or_default();
        let joined = if wslenv.is_empty() {
            "MECCHA_NOTIFY_TITLE/u:MECCHA_NOTIFY_BODY/u".to_string()
        } else {
            format!("{wslenv}:MECCHA_NOTIFY_TITLE/u:MECCHA_NOTIFY_BODY/u")
        };
        c.env("WSLENV", joined);
        c
    } else {
        let mut c = std::process::Command::new("notify-send");
        // Arguments, not a shell: nothing is interpreted.
        c.args(["--app-name=Meccha", "--", &title, &body]);
        c
    };
    cmd.env("MECCHA_NOTIFY_TITLE", &title)
        .env("MECCHA_NOTIFY_BODY", &body)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

/// What a hook command receives about one notification: environment
/// variables (`MECCHA_NOTIFY_ID`, `_KIND`, `_TITLE`, `_BODY`, `_MISSION`,
/// `_CWD`, `_OPTIONS` as JSON, `_REPLY`: the exact command that answers it)
/// and the same fields as one JSON object on stdin. No text is ever
/// spliced into the command line.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Payload {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub reply: String,
}

/// Desktop toast and hook command for one notification (the REPL's
/// presence-gated alerts use this; the daemon calls it from [`notify`]).
pub fn external(desktop_on: bool, command: Option<&str>, payload: &Payload) {
    if SILENT.load(Ordering::SeqCst) {
        return;
    }
    if desktop_on {
        desktop(&payload.title, &payload.body);
    }
    if let Some(command) = command.filter(|c| !c.trim().is_empty()) {
        run_hook(command, payload);
    }
}

/// The environment a hook command runs with (see [`Payload`]).
pub fn hook_env(payload: &Payload) -> Vec<(&'static str, String)> {
    vec![
        ("MECCHA_NOTIFY_ID", clip(&payload.id, 200)),
        ("MECCHA_NOTIFY_KIND", clip(&payload.kind, 40)),
        ("MECCHA_NOTIFY_TITLE", clip(&payload.title, 200)),
        ("MECCHA_NOTIFY_BODY", clip(&payload.body, 2000)),
        ("MECCHA_NOTIFY_MISSION", clip(&payload.mission, 64)),
        ("MECCHA_NOTIFY_CWD", clip(&payload.cwd, 1000)),
        ("MECCHA_NOTIFY_OPTIONS", serde_json::to_string(&payload.options).unwrap_or_else(|_| "[]".into())),
        ("MECCHA_NOTIFY_REPLY", clip(&payload.reply, 400)),
    ]
}

fn run_hook(command: &str, payload: &Payload) {
    use std::io::Write as _;
    let mut cmd = meccha_sys::shell::command(&meccha_sys::shell::run_plain(command, None));
    for (key, value) in hook_env(payload) {
        cmd.env(key, value);
    }
    let child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        let json = serde_json::to_string(payload).unwrap_or_default();
        std::thread::spawn(move || {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(json.as_bytes());
                let _ = stdin.write_all(b"\n");
            }
            let _ = child.wait();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toast_script_takes_no_interpolated_text() {
        assert!(!TOAST_SCRIPT.contains("{}"));
        assert!(TOAST_SCRIPT.contains("$env:MECCHA_NOTIFY_TITLE") && TOAST_SCRIPT.contains("$env:MECCHA_NOTIFY_BODY"));
        assert_eq!(clip("a\u{1b}[31mb", 10), "a[31mb");
    }

    #[test]
    fn the_hook_gets_the_reply_command_and_options_without_interpolation() {
        let payload = Payload {
            id: "q:m1:Q3".into(),
            kind: "question".into(),
            title: "Meccha · perf".into(),
            body: "Q3 Store: SQLite or Postgres? $(rm -rf /)".into(),
            mission: "3f2a9c1e".into(),
            cwd: "/w".into(),
            options: vec!["SQLite".into(), "Postgres".into()],
            reply: "meccha answer 3f2a9c1e Q3".into(),
        };
        let env: std::collections::HashMap<&str, String> = hook_env(&payload).into_iter().collect();
        assert_eq!(env["MECCHA_NOTIFY_REPLY"], "meccha answer 3f2a9c1e Q3");
        assert_eq!(env["MECCHA_NOTIFY_OPTIONS"], "[\"SQLite\",\"Postgres\"]");
        assert_eq!(env["MECCHA_NOTIFY_MISSION"], "3f2a9c1e");
        // The body travels as data, never as part of the command.
        assert!(env["MECCHA_NOTIFY_BODY"].contains("$(rm -rf /)"));
        let back: Payload = serde_json::from_str(&serde_json::to_string(&payload).unwrap()).unwrap();
        assert_eq!(back, payload);
    }
}
