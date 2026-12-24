//! Notifications through the terminal, in the REPL and attached sessions.
//!
//! Rules (presence-aware, once per item):
//!
//! - Two classes. *Needs you* (a question, a held action, a permission
//!   dialog unanswered for 6 s, an escalation, a budget stop) may
//!   interrupt; *done* (a mission ended, a turn of 30 s or more ended, a
//!   background command finished) is sent only when the user was away when
//!   it happened. Everything else is FYI and goes to the catch-up and the
//!   digest only.
//! - Presence decides delivery ([`crate::presence`]): nothing is sent to a
//!   present user. An item that appears while they are present but not
//!   touching anything waits; it is sent once they are away (bounded
//!   deferral, the bound being `awayAfterSecs`), and never if they typed
//!   after it appeared (they saw it).
//! - Once per item: an item is never notified twice; two or more within
//!   10 s coalesce into one (`Meccha · 3 things need you`); viewing an
//!   item clears its notification where the channel can (kitty's OSC 99).
//! - Channel `auto`, detected per terminal: kitty → OSC 99; Ghostty,
//!   WezTerm, iTerm2 → OSC 9; VTE, foot, Windows Terminal → OSC 777 plus
//!   BEL (Windows Terminal's `bellStyle: notification` and taskbar flash);
//!   inside tmux the sequence goes through the DCS passthrough wrapper
//!   plus a BEL (tmux's window bell flag); anything else → BEL.
//! - The desktop toast and the hook command (`daemon::notify`) stay; the
//!   hook gets `MECCHA_NOTIFY_ID`, `_MISSION`, `_CWD`, `_KIND`,
//!   `_OPTIONS` (JSON) and `_REPLY` (the exact command that answers) plus
//!   the same fields as JSON on stdin.
//!
//! [`supervise`] is the REPL's watcher: it reads the attention model every
//! half second, delivers what is due, and drives the window title and the
//! taskbar progress ([`crate::term_status`]).

use crate::attention::{self, Item, Kind};
use crate::presence::{self, Presence};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

// ── Settings ────────────────────────────────────────────────────────────

/// `"notify": {…}` in settings.json (`daemon.notify` in config.json is an
/// alias for `desktop` and `command`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct NotifyPrefs {
    /// `auto` (default), `osc9`, `osc777`, `osc99`, `bell`, or `off`.
    pub channel: Option<String>,
    /// `away` (default), `always`, or `never`.
    pub when: Option<String>,
    /// Which classes notify: `needs_you`, `done` (default both).
    pub kinds: Option<Vec<String>>,
    /// Desktop toast (notify-send / WSL toast), default off.
    pub desktop: Option<bool>,
    /// A shell command run for each notification.
    pub command: Option<String>,
}

impl NotifyPrefs {
    pub fn merge(&mut self, other: NotifyPrefs) {
        if other.channel.is_some() {
            self.channel = other.channel;
        }
        if other.when.is_some() {
            self.when = other.when;
        }
        if other.kinds.is_some() {
            self.kinds = other.kinds;
        }
        if other.desktop.is_some() {
            self.desktop = other.desktop;
        }
        if other.command.is_some() {
            self.command = other.command;
        }
    }

    fn wants(&self, class: AlertClass) -> bool {
        let name = match class {
            AlertClass::NeedsYou => "needs_you",
            AlertClass::Done => "done",
        };
        self.kinds.as_ref().map(|k| k.iter().any(|x| x == name)).unwrap_or(true)
    }

    /// One line for `/config`.
    pub fn describe(&self, terminal: &Terminal) -> String {
        let when = self.when.as_deref().unwrap_or("away");
        if when == "never" || self.channel.as_deref() == Some("off") {
            return "off".to_string();
        }
        let mut parts = vec![format!("{} · when {}", terminal.channel.label(), if when == "always" { "always" } else { "you're away" })];
        if self.desktop.unwrap_or(false) {
            parts.push("desktop".to_string());
        }
        if self.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            parts.push("hook command".to_string());
        }
        parts.join(" · ")
    }
}

// ── Terminals and channels ──────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// kitty: ids, can be closed later.
    Osc99,
    /// iTerm2 style: Ghostty, WezTerm, iTerm2.
    Osc9,
    /// urxvt style: VTE, foot, Windows Terminal ≥ 1.26 (with allowOSC777).
    Osc777,
    Bell,
    Off,
}

impl Channel {
    pub fn label(self) -> &'static str {
        match self {
            Channel::Osc99 => "terminal (OSC 99)",
            Channel::Osc9 => "terminal (OSC 9)",
            Channel::Osc777 => "terminal (OSC 777)",
            Channel::Bell => "terminal bell",
            Channel::Off => "off",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "osc99" | "kitty" => Channel::Osc99,
            "osc9" => Channel::Osc9,
            "osc777" => Channel::Osc777,
            "bell" | "bel" | "terminal_bell" => Channel::Bell,
            "off" | "none" => Channel::Off,
            _ => return None,
        })
    }
}

/// What this terminal can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub channel: Channel,
    /// A BEL follows the notification (window bell flags, taskbar flash).
    pub bell_too: bool,
    /// Inside tmux: wrap sequences for passthrough.
    pub tmux: bool,
    /// Implements OSC 9;4 progress (Windows Terminal, Ghostty, ConEmu).
    pub progress: bool,
    /// Windows Terminal.
    pub windows_terminal: bool,
}

/// Detect the terminal from its environment (`get` reads a variable).
/// `forced` is the `notify.channel` setting.
pub fn detect(get: &dyn Fn(&str) -> Option<String>, forced: Option<&str>) -> Terminal {
    let has = |k: &str| get(k).is_some_and(|v| !v.is_empty());
    let term = get("TERM").unwrap_or_default();
    let program = get("TERM_PROGRAM").unwrap_or_default();
    let tmux = has("TMUX");
    let screen = has("STY") && !tmux;
    let windows_terminal = has("WT_SESSION");
    let kitty = term == "xterm-kitty" || has("KITTY_WINDOW_ID");
    let ghostty = program == "ghostty" || has("GHOSTTY_RESOURCES_DIR") || term == "xterm-ghostty";
    let wezterm = program == "WezTerm" || has("WEZTERM_PANE");
    let iterm = program == "iTerm.app" || has("ITERM_SESSION_ID");
    let vte = has("VTE_VERSION");
    let foot = term.starts_with("foot");
    let conemu = get("ConEmuANSI").as_deref() == Some("ON") || has("ConEmuPID");
    let (channel, bell_too) = if kitty {
        (Channel::Osc99, false)
    } else if ghostty || wezterm || iterm {
        (Channel::Osc9, false)
    } else if vte || foot || windows_terminal {
        (Channel::Osc777, true)
    } else {
        (Channel::Bell, false)
    };
    let (channel, bell_too) = match forced.and_then(Channel::parse) {
        Some(c) => (c, c != Channel::Bell && c != Channel::Off && (tmux || windows_terminal)),
        None if screen => (Channel::Bell, false),
        None => (channel, bell_too || tmux),
    };
    Terminal { channel, bell_too, tmux, progress: windows_terminal || ghostty || conemu, windows_terminal }
}

/// This process's terminal.
pub fn this_terminal(forced: Option<&str>) -> Terminal {
    detect(&|k| std::env::var(k).ok(), forced)
}

/// Text safe inside an OSC string: no control characters (an ESC or BEL
/// would end the sequence early), one line, at most `max` characters.
pub fn osc_text(text: &str, max: usize) -> String {
    // What leaves for the terminal's title bar or notification centre never
    // carries a registered secret: its stand-in instead (security, V7).
    let text = crate::security::secrets::redact(text);
    let flat: String = text
        .chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control() && !matches!(*c, '\u{9b}' | '\u{9c}' | '\u{9d}'))
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// Wrap a sequence for tmux's passthrough (`allow-passthrough on`): DCS
/// `tmux;` with every ESC doubled, ended by ST.
pub fn tmux_wrap(seq: &str) -> String {
    format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
}

/// The bytes that raise a notification `title`/`body` on `terminal`.
/// `id` is used by OSC 99 (so it can be closed later).
pub fn notification_bytes(terminal: &Terminal, id: u64, title: &str, body: &str) -> String {
    let title = osc_text(title, 80);
    let body = osc_text(body, 240);
    let seq = match terminal.channel {
        Channel::Off => return String::new(),
        Channel::Bell => String::new(),
        Channel::Osc9 => {
            let text = if body.is_empty() { title } else { format!("{title}: {body}") };
            // `9;4` is progress: a body starting with "4;" would be misread.
            let text = if text.starts_with("4;") { format!(" {text}") } else { text };
            format!("\x1b]9;{text}\x07")
        }
        Channel::Osc777 => format!("\x1b]777;notify;{};{}\x1b\\", title.replace(';', ","), body.replace(';', ",")),
        Channel::Osc99 => format!("\x1b]99;i={id}:d=0;{title}\x1b\\\x1b]99;i={id}:p=body;{body}\x1b\\"),
    };
    let mut out = if terminal.tmux && !seq.is_empty() { tmux_wrap(&seq) } else { seq };
    if terminal.channel == Channel::Bell || terminal.bell_too {
        out.push('\x07');
    }
    out
}

/// Close an OSC 99 notification (kitty); nothing elsewhere.
pub fn close_bytes(terminal: &Terminal, id: u64) -> String {
    if terminal.channel != Channel::Osc99 {
        return String::new();
    }
    let seq = format!("\x1b]99;i={id}:p=close;\x1b\\");
    if terminal.tmux {
        tmux_wrap(&seq)
    } else {
        seq
    }
}

/// One `write()` to the terminal: OSC strings are invisible and never move
/// the cursor, so they can go out between any two frames.
pub fn write_terminal(bytes: &str) {
    use std::io::IsTerminal as _;
    if bytes.is_empty() || !std::io::stdout().is_terminal() || SILENT.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let data = bytes.as_bytes();
    let mut done = 0;
    while done < data.len() {
        let n = unsafe { libc::write(libc::STDOUT_FILENO, data[done..].as_ptr().cast(), data.len() - done) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        done += n as usize;
    }
}

static SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests: write nothing to the terminal.
pub fn silence_for_tests() {
    SILENT.store(true, std::sync::atomic::Ordering::Relaxed);
}

// ── Alerts and the gate ─────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertClass {
    NeedsYou,
    Done,
}

/// One notification to deliver.
#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub id: String,
    pub class: AlertClass,
    pub title: String,
    pub body: String,
    /// `notification_type` for hooks: question, held_action,
    /// permission_prompt, escalation, mission_done, idle_prompt.
    pub kind: String,
    pub mission: String,
    pub cwd: String,
    pub options: Vec<String>,
    pub reply: Option<String>,
}

impl Alert {
    pub fn from_item(item: &Item, project: &str) -> Self {
        let now = chrono::Utc::now();
        let who = if item.agent.is_empty() || item.agent == attention::MAIN { project.to_string() } else { item.agent.clone() };
        let mut body = item.headline(now);
        if item.mission.is_empty() && item.kind != Kind::Permission {
            body.push_str(&format!(" · ctrl+g to {}", item.verb()));
        } else if let Some(reply) = item.reply_command() {
            body.push_str(&format!(" · {reply}"));
        }
        Alert {
            id: item.id.clone(),
            class: if item.needs_you() { AlertClass::NeedsYou } else { AlertClass::Done },
            title: format!("Meccha · {who}"),
            body,
            kind: item.kind.notification_type().to_string(),
            mission: item.mission.clone(),
            cwd: item.cwd.clone(),
            options: item.options.iter().map(|o| o.label.clone()).collect(),
            reply: item.reply_command(),
        }
    }
}

/// Items wait this long before they count (a permission dialog answered
/// within 6 s never notifies).
const PERMISSION_GRACE: Duration = Duration::from_secs(6);
/// Alerts this close together coalesce into one.
pub const COALESCE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Gate {
    /// Item id → when it first appeared.
    appeared: HashMap<String, Instant>,
    /// Delivered (or deliberately skipped because the user saw it).
    done: HashSet<String>,
    /// Ids delivered through OSC 99, with their kitty id, to close on view.
    kitty: HashMap<String, u64>,
    /// Ready to go but held for coalescing, with when the window opened.
    batch: Vec<Alert>,
    last_sent: Option<Instant>,
}

/// What the gate decided this tick.
#[derive(Debug, Default, PartialEq)]
pub struct Decision {
    /// Alerts to deliver now (already coalesced).
    pub deliver: Vec<Alert>,
    /// Ids that appeared this tick (attached sessions print a line).
    pub appeared: Vec<String>,
}

impl Gate {
    /// One tick. `items` are the attention items now; `presence` the user's;
    /// `idle` the time since their last key; `when` the `notify.when` rule.
    pub fn tick(&mut self, items: &[Item], presence: Presence, idle: Duration, now: Instant, project: &str, prefs: &NotifyPrefs) -> Decision {
        let mut decision = Decision::default();
        let when = prefs.when.as_deref().unwrap_or("away");
        let live: HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
        self.appeared.retain(|id, _| live.contains(id.as_str()));
        for item in items.iter().filter(|i| i.needs_you()) {
            let first = *self.appeared.entry(item.id.clone()).or_insert_with(|| {
                decision.appeared.push(item.id.clone());
                now
            });
            if self.done.contains(&item.id) || attention::viewed(&item.id) {
                continue;
            }
            let age = now.saturating_duration_since(first);
            if item.kind == Kind::Permission && age < PERMISSION_GRACE {
                continue;
            }
            if when == "never" || !prefs.wants(AlertClass::NeedsYou) {
                self.done.insert(item.id.clone());
                continue;
            }
            if when != "always" && presence == Presence::Present {
                // Typed since it appeared: they saw it.
                if idle < age {
                    self.done.insert(item.id.clone());
                }
                continue;
            }
            self.done.insert(item.id.clone());
            self.batch.push(Alert::from_item(item, project));
        }
        decision.deliver = self.flush(now);
        decision
    }

    /// A done-class event (turn or mission ended, background command
    /// finished): sent only when the user was not present.
    pub fn event(&mut self, alert: Alert, presence: Presence, now: Instant, prefs: &NotifyPrefs) -> Vec<Alert> {
        let when = prefs.when.as_deref().unwrap_or("away");
        if when == "never" || !prefs.wants(alert.class) || self.done.contains(&alert.id) {
            return Vec::new();
        }
        if when != "always" && presence == Presence::Present {
            return Vec::new();
        }
        self.done.insert(alert.id.clone());
        self.batch.push(alert);
        self.flush(now)
    }

    /// Send what is batched: the first alert after a quiet stretch goes at
    /// once; later ones within [`COALESCE`] wait and go together.
    pub fn flush(&mut self, now: Instant) -> Vec<Alert> {
        if self.batch.is_empty() {
            return Vec::new();
        }
        let quiet = self.last_sent.map(|t| now.saturating_duration_since(t) >= COALESCE).unwrap_or(true);
        if !quiet {
            return Vec::new();
        }
        self.last_sent = Some(now);
        let batch = std::mem::take(&mut self.batch);
        if batch.len() == 1 {
            return batch;
        }
        let needs = batch.iter().filter(|a| a.class == AlertClass::NeedsYou).count();
        let title = if needs == batch.len() {
            format!("Meccha · {} things need you", batch.len())
        } else {
            format!("Meccha · {} updates", batch.len())
        };
        let body = batch.iter().map(|a| a.body.split(" · ctrl+g").next().unwrap_or(&a.body).to_string()).collect::<Vec<_>>().join("; ");
        let first = &batch[0];
        vec![Alert {
            id: format!("batch:{}", batch.iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(",")),
            class: if needs > 0 { AlertClass::NeedsYou } else { AlertClass::Done },
            title,
            body,
            kind: first.kind.clone(),
            mission: first.mission.clone(),
            cwd: first.cwd.clone(),
            options: Vec::new(),
            reply: None,
        }]
    }
}

// ── The process-wide notifier ───────────────────────────────────────────

struct Notifier {
    gate: Gate,
    prefs: NotifyPrefs,
    terminal: Terminal,
    project: String,
    next_kitty: u64,
    /// Lines for attached sessions to show above the composer.
    announcements: Vec<String>,
}

static NOTIFIER: Mutex<Option<Notifier>> = Mutex::new(None);

/// Configure the REPL's notifications (call once at startup).
pub fn configure(prefs: NotifyPrefs, project: &str) {
    let terminal = this_terminal(prefs.channel.as_deref());
    *NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(Notifier { gate: Gate::default(), prefs, terminal, project: project.to_string(), next_kitty: 1, announcements: Vec::new() });
}

pub fn configured() -> bool {
    NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).is_some()
}

/// The configured terminal and settings, for `/config`.
pub fn describe() -> Option<String> {
    NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.prefs.describe(&n.terminal))
}

pub fn terminal() -> Option<Terminal> {
    NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.terminal.clone())
}

/// Lines waiting to be shown above the idle composer (one per new item).
pub fn take_announcements() -> Vec<String> {
    let lines = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).as_mut().map(|n| std::mem::take(&mut n.announcements)).unwrap_or_default();
    lines.into_iter().map(|l| crate::security::secrets::redact(&l).into_owned()).collect()
}

/// The muted line an attached session shows for a new item:
/// `? perf needs you · Q3 Store: … · ctrl+g to answer`.
pub fn announcement(item: &Item) -> String {
    let now = chrono::Utc::now();
    let who = if item.agent.is_empty() || item.agent == attention::MAIN { String::new() } else { format!("{} needs you · ", item.agent) };
    format!("{} {who}{} · ctrl+g to {}", item.glyph(), item.headline(now), item.verb())
}

/// Deliver alerts through every configured channel.
fn deliver(notifier: &mut Notifier, alerts: Vec<Alert>) -> Vec<Alert> {
    // Hooks, `notify.command` and desktop notifications get stand-ins for
    // secrets too, not only the terminal.
    let alerts: Vec<Alert> = alerts.into_iter().map(redacted).collect();
    for alert in &alerts {
        let id = notifier.next_kitty;
        notifier.next_kitty += 1;
        if notifier.terminal.channel == Channel::Osc99 {
            for part in alert.id.trim_start_matches("batch:").split(',') {
                notifier.gate.kitty.insert(part.to_string(), id);
            }
        }
        write_terminal(&notification_bytes(&notifier.terminal, id, &alert.title, &alert.body));
        crate::daemon::notify::external(
            notifier.prefs.desktop.unwrap_or(false),
            notifier.prefs.command.as_deref(),
            &crate::daemon::notify::Payload {
                id: alert.id.clone(),
                kind: alert.kind.clone(),
                title: alert.title.clone(),
                body: alert.body.clone(),
                mission: alert.mission.clone(),
                cwd: alert.cwd.clone(),
                options: alert.options.clone(),
                reply: alert.reply.clone().unwrap_or_default(),
            },
        );
    }
    alerts
}

fn redacted(mut alert: Alert) -> Alert {
    let shown = |t: &str| crate::security::secrets::redact(t).into_owned();
    alert.title = shown(&alert.title);
    alert.body = shown(&alert.body);
    for option in alert.options.iter_mut() {
        *option = shown(option);
    }
    alert
}

/// `/notify test`: deliver one notification now, whatever the presence.
/// False when notifications are not configured.
pub fn test() -> bool {
    let mut guard = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner());
    let Some(n) = guard.as_mut() else { return false };
    let project = n.project.clone();
    let alert = Alert {
        id: "test".into(),
        class: AlertClass::Done,
        title: format!("Meccha · {project}"),
        body: "Notifications work in this terminal".into(),
        kind: "test".into(),
        mission: String::new(),
        cwd: String::new(),
        options: Vec::new(),
        reply: None,
    };
    deliver(n, vec![alert]);
    true
}

/// The user viewed item `id`: close its notification where possible.
pub fn cleared(id: &str) {
    let bytes = {
        let mut guard = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner());
        let Some(n) = guard.as_mut() else { return };
        n.gate.done.insert(id.to_string());
        match n.gate.kitty.remove(id) {
            Some(kitty) => close_bytes(&n.terminal, kitty),
            None => String::new(),
        }
    };
    write_terminal(&bytes);
}

/// One watcher tick: returns what was delivered (for the Notification hook).
pub fn tick() -> Vec<Alert> {
    let items = attention::items();
    let mut guard = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner());
    let Some(n) = guard.as_mut() else { return Vec::new() };
    let project = n.project.clone();
    let decision = n.gate.tick(&items, presence::local(), presence::idle(), Instant::now(), &project, &n.prefs);
    for id in &decision.appeared {
        // Another process's item (a daemon mission) shows above the idle
        // composer; this session's own are already in its footer.
        if let Some(item) = items.iter().find(|i| &i.id == id && !i.mission.is_empty()) {
            n.announcements.push(announcement(item));
        }
    }
    deliver(n, decision.deliver)
}

/// A done-class event happened: notify when the user is not present.
pub fn event(alert: Alert) -> Vec<Alert> {
    let mut guard = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner());
    let Some(n) = guard.as_mut() else { return Vec::new() };
    let prefs = n.prefs.clone();
    let out = n.gate.event(alert, presence::local(), Instant::now(), &prefs);
    deliver(n, out)
}

/// A turn ended. Turns of 30 s or more notify when the user was away.
pub fn turn_finished(duration: Duration, failed: bool) -> Vec<Alert> {
    if duration < Duration::from_secs(30) {
        return Vec::new();
    }
    let project = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.project.clone()).unwrap_or_default();
    let took = crate::mission::short_duration(duration.as_secs() as i64);
    event(Alert {
        id: format!("turn:{}", chrono::Utc::now().timestamp_millis()),
        class: AlertClass::Done,
        title: format!("Meccha · {project}"),
        body: if failed { format!("Stopped with an error after {took}") } else { format!("Done in {took} · waiting for you") },
        kind: "idle_prompt".to_string(),
        mission: String::new(),
        cwd: String::new(),
        options: Vec::new(),
        reply: None,
    })
}

/// A background command ended while the composer waited.
pub fn background_finished(line: &str) -> Vec<Alert> {
    let project = NOTIFIER.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.project.clone()).unwrap_or_default();
    event(Alert {
        id: format!("bg:{line}"),
        class: AlertClass::Done,
        title: format!("Meccha · {project}"),
        body: line.to_string(),
        kind: "idle_prompt".to_string(),
        mission: String::new(),
        cwd: String::new(),
        options: Vec::new(),
        reply: None,
    })
}

/// A mission ended (`Done · Speed up the parser 2x · 3 of 3 met`).
pub fn mission_finished(id: &str, who: &str, body: &str) -> Vec<Alert> {
    event(Alert {
        id: format!("mission-done:{id}"),
        class: AlertClass::Done,
        title: format!("Meccha · {who}"),
        body: body.to_string(),
        kind: "mission_done".to_string(),
        mission: id.to_string(),
        cwd: String::new(),
        options: Vec::new(),
        reply: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::tests::question;

    #[test]
    fn notifications_and_titles_carry_stand_ins_not_secrets() {
        let token = crate::security::secrets::unique("ghp_alerts");
        let standin = crate::security::secrets::register("ALERTS_TEST_TOKEN", &token, "environment").expect("a secret");
        let text = osc_text(&format!("Held: curl -H 'Authorization: {token}' https://x"), 200);
        assert!(!text.contains(&token) && text.contains(&standin), "{text}");
        let title = crate::term_status::title_bytes(&format!("deploy {token}"), false);
        assert!(!title.contains(&token), "{title}");
        let mut alert = Alert::from_item(&question("Q1", "2026-12-23T10:00:00Z"), "p");
        (alert.title, alert.body, alert.options) = (format!("t {token}"), format!("b {token}"), vec![token.clone()]);
        let alert = redacted(alert);
        assert!(![alert.title, alert.body, alert.options.join("")].iter().any(|t| t.contains(&token)));
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k: &str| map.get(k).cloned()
    }

    #[test]
    fn each_terminal_gets_its_own_channel() {
        let t = |pairs: &[(&str, &str)]| detect(&env(pairs), None);
        assert_eq!(t(&[("TERM", "xterm-kitty")]).channel, Channel::Osc99);
        assert_eq!(t(&[("TERM_PROGRAM", "ghostty")]).channel, Channel::Osc9);
        assert!(t(&[("TERM_PROGRAM", "ghostty")]).progress);
        assert_eq!(t(&[("TERM_PROGRAM", "WezTerm")]).channel, Channel::Osc9);
        assert_eq!(t(&[("TERM_PROGRAM", "iTerm.app")]).channel, Channel::Osc9);
        assert!(!t(&[("TERM_PROGRAM", "iTerm.app")]).progress, "iTerm2 reads OSC 9 as a notification");
        let wt = t(&[("WT_SESSION", "abc"), ("TERM", "xterm-256color")]);
        assert_eq!((wt.channel, wt.bell_too, wt.progress), (Channel::Osc777, true, true));
        assert_eq!(t(&[("VTE_VERSION", "7600")]).channel, Channel::Osc777);
        assert_eq!(t(&[("TERM", "foot")]).channel, Channel::Osc777);
        assert_eq!(t(&[("TERM", "xterm-256color")]).channel, Channel::Bell);
        let tmux = t(&[("TMUX", "/tmp/tmux-1/default,1,0"), ("WT_SESSION", "x"), ("TERM_PROGRAM", "tmux")]);
        assert!(tmux.tmux && tmux.bell_too && tmux.channel == Channel::Osc777);
        assert_eq!(t(&[("STY", "1.pts")]).channel, Channel::Bell);
        assert_eq!(detect(&env(&[("TERM", "xterm-kitty")]), Some("bell")).channel, Channel::Bell);
        assert_eq!(detect(&env(&[]), Some("off")).channel, Channel::Off);
    }

    #[test]
    fn notification_bytes_per_channel() {
        let term = |channel, tmux, bell_too| Terminal { channel, bell_too, tmux, progress: false, windows_terminal: false };
        assert_eq!(notification_bytes(&term(Channel::Osc9, false, false), 1, "Meccha · perf", "Q3 Store"), "\x1b]9;Meccha · perf: Q3 Store\x07");
        assert_eq!(notification_bytes(&term(Channel::Osc777, false, true), 1, "T;x", "a;b"), "\x1b]777;notify;T,x;a,b\x1b\\\x07");
        assert_eq!(
            notification_bytes(&term(Channel::Osc99, false, false), 7, "T", "B"),
            "\x1b]99;i=7:d=0;T\x1b\\\x1b]99;i=7:p=body;B\x1b\\"
        );
        assert_eq!(close_bytes(&term(Channel::Osc99, false, false), 7), "\x1b]99;i=7:p=close;\x1b\\");
        assert_eq!(notification_bytes(&term(Channel::Bell, false, false), 1, "T", "B"), "\x07");
        assert_eq!(notification_bytes(&term(Channel::Off, false, false), 1, "T", "B"), "");
        // tmux: DCS passthrough with doubled ESCs, then a bell for the
        // window flag.
        assert_eq!(notification_bytes(&term(Channel::Osc9, true, true), 1, "T", "B"), "\x1bPtmux;\x1b\x1b]9;T: B\x07\x1b\\\x07");
        // Text can never end the sequence early.
        assert_eq!(osc_text("a\x1b]0;evil\x07b\nc", 50), "a]0;evilb c");
        assert!(!notification_bytes(&term(Channel::Osc9, false, false), 1, "4;3", "").starts_with("\x1b]9;4;"));
    }

    fn prefs() -> NotifyPrefs {
        NotifyPrefs::default()
    }

    #[test]
    fn nothing_reaches_a_present_user_and_each_item_notifies_once() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        let items = vec![question("Q1", "2026-12-23T10:00:00Z")];
        // Present and typing: never notified.
        let d = gate.tick(&items, Presence::Present, Duration::from_secs(1), t0, "proj", &prefs());
        assert_eq!(d.appeared, vec![items[0].id.clone()]);
        assert!(d.deliver.is_empty());
        let d = gate.tick(&items, Presence::Present, Duration::from_millis(100), t0 + Duration::from_secs(2), "proj", &prefs());
        assert!(d.deliver.is_empty() && d.appeared.is_empty());
        // They saw it (typed after it appeared): leaving later sends nothing.
        let d = gate.tick(&items, Presence::Away, Duration::from_secs(900), t0 + Duration::from_secs(900), "proj", &prefs());
        assert!(d.deliver.is_empty());

        // Away: one notification, once.
        let mut gate = Gate::default();
        let d = gate.tick(&items, Presence::Away, Duration::from_secs(900), t0, "proj", &prefs());
        assert_eq!(d.deliver.len(), 1);
        assert_eq!(d.deliver[0].title, "Meccha · proj");
        assert!(d.deliver[0].body.starts_with("Q1 Store: SQLite or Postgres"), "{:?}", d.deliver[0]);
        let d = gate.tick(&items, Presence::Away, Duration::from_secs(900), t0 + Duration::from_secs(30), "proj", &prefs());
        assert!(d.deliver.is_empty());
    }

    #[test]
    fn a_focused_but_untouched_terminal_is_notified_once_the_user_counts_as_away() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        let items = vec![question("Q1", "x")];
        // Present (focused) but idle since before it appeared: deferred.
        let d = gate.tick(&items, Presence::Present, Duration::from_secs(300), t0, "p", &prefs());
        assert!(d.deliver.is_empty());
        let d = gate.tick(&items, Presence::Away, Duration::from_secs(600), t0 + Duration::from_secs(300), "p", &prefs());
        assert_eq!(d.deliver.len(), 1);
    }

    #[test]
    fn bursts_coalesce_and_permissions_wait_six_seconds() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        let one = vec![question("Q1", "a")];
        assert_eq!(gate.tick(&one, Presence::Away, Duration::from_secs(900), t0, "p", &prefs()).deliver.len(), 1);
        let three = vec![question("Q1", "a"), question("Q2", "b"), question("Q3", "c")];
        // Within 10 s of the last one: held.
        assert!(gate.tick(&three, Presence::Away, Duration::from_secs(900), t0 + Duration::from_secs(2), "p", &prefs()).deliver.is_empty());
        let d = gate.tick(&three, Presence::Away, Duration::from_secs(900), t0 + Duration::from_secs(11), "p", &prefs());
        assert_eq!(d.deliver.len(), 1);
        assert_eq!(d.deliver[0].title, "Meccha · 2 things need you");

        let mut gate = Gate::default();
        let mut perm = question("P", "z");
        perm.kind = Kind::Permission;
        perm.id = "perm:1".into();
        let items = vec![perm];
        assert!(gate.tick(&items, Presence::Away, Duration::from_secs(900), t0, "p", &prefs()).deliver.is_empty());
        assert_eq!(gate.tick(&items, Presence::Away, Duration::from_secs(900), t0 + Duration::from_secs(7), "p", &prefs()).deliver.len(), 1);
    }

    #[test]
    fn done_events_notify_only_when_away_and_settings_can_turn_classes_off() {
        let mut gate = Gate::default();
        let t0 = Instant::now();
        let alert = |id: &str| Alert {
            id: id.into(),
            class: AlertClass::Done,
            title: "Meccha · p".into(),
            body: "Done in 4m".into(),
            kind: "idle_prompt".into(),
            mission: String::new(),
            cwd: String::new(),
            options: Vec::new(),
            reply: None,
        };
        assert!(gate.event(alert("t1"), Presence::Present, t0, &prefs()).is_empty());
        assert_eq!(gate.event(alert("t2"), Presence::Away, t0, &prefs()).len(), 1);
        let only_needs = NotifyPrefs { kinds: Some(vec!["needs_you".into()]), ..Default::default() };
        assert!(gate.event(alert("t3"), Presence::Away, t0 + Duration::from_secs(60), &only_needs).is_empty());
        let never = NotifyPrefs { when: Some("never".into()), ..Default::default() };
        let mut gate = Gate::default();
        assert!(gate.tick(&[question("Q9", "a")], Presence::Away, Duration::from_secs(900), t0, "p", &never).deliver.is_empty());
    }
}
