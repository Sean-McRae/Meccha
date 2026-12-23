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
    if settings.desktop.unwrap_or(false) {
        desktop(title, body);
    }
    if let Some(command) = settings.command.as_deref().filter(|c| !c.trim().is_empty()) {
        run_hook(command, &note);
    }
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
    let mut cmd = if is_wsl() {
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

fn run_hook(command: &str, note: &Notification) {
    let child = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .env("MECCHA_NOTIFY_KIND", note.kind.as_str())
        .env("MECCHA_NOTIFY_TITLE", clip(&note.title, 200))
        .env("MECCHA_NOTIFY_BODY", clip(&note.body, 2000))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || {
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
}
