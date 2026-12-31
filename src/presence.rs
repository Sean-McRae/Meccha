//! Is anyone at the terminal? "Attended" means *present*, measured from two
//! cheap signals: focus reports (`CSI ?1004h` makes the terminal send
//! `CSI I` on focus and `CSI O` when focus leaves) and the time since the
//! last key. Every input path reports here: the idle composer, the live
//! composer, dialogs and the viewer.
//!
//! Three levels:
//!
//! - [`Presence::Present`]: the terminal is focused (and touched in the
//!   last [`away_after`]), or a key arrived in the last two minutes.
//!   Nothing interrupts a present user: no notification, no title flash.
//! - [`Presence::Idle`]: not visibly looking, but probably near (the
//!   terminal sends no focus reports and no key came for two minutes).
//!   Notifications go out; questions still get the attended deadline.
//! - [`Presence::Away`]: unfocused for two minutes, or no key for
//!   [`away_after`] (default 10 minutes). Questions follow the unattended
//!   rule.
//!
//! Without focus reports (the terminal ignores `CSI ?1004h`), key idle time
//! alone decides. A daemon has no terminal: attached clients report their
//! presence over the socket ([`set_remote`]), and a daemon mission asking
//! while someone sits at an attached REPL gets the attended window.

use std::collections::HashMap;
use std::io::{IsTerminal as _, Write as _};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Presence {
    Present,
    Idle,
    Away,
}

impl Presence {
    pub fn as_str(self) -> &'static str {
        match self {
            Presence::Present => "present",
            Presence::Idle => "idle",
            Presence::Away => "away",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "present" => Some(Presence::Present),
            "idle" => Some(Presence::Idle),
            "away" => Some(Presence::Away),
            _ => None,
        }
    }

    /// Someone can answer a question with the attended deadline.
    pub fn attended(self) -> bool {
        self != Presence::Away
    }
}

/// A key within this long keeps the user present even when the window
/// lost focus (they glanced at a browser), and is what "present" means
/// without focus reports.
pub const RECENT_KEY: Duration = Duration::from_secs(120);

/// Default for `missions.awayAfterSecs`: no key for this long is away,
/// focused or not.
pub const DEFAULT_AWAY_AFTER: Duration = Duration::from_secs(600);

static TYPING: std::sync::LazyLock<tokio::sync::watch::Sender<bool>> = std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(false));

/// Whether a message is being written or spoken: from its first letter until
/// it is sent or gone.
pub fn types(now: bool) {
    TYPING.send_if_modified(|was| std::mem::replace(was, now) != now);
}

static SAYS: std::sync::LazyLock<tokio::sync::watch::Sender<Option<String>>> = std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(None));

/// What the person has said when it may be all they wanted to say; none once
/// they go on, and when it was sent.
pub fn says(words: Option<String>) {
    SAYS.send_if_modified(|was| {
        let new = *was != words;
        *was = words;
        new
    });
}

pub fn says_what() -> tokio::sync::watch::Receiver<Option<String>> {
    SAYS.subscribe()
}

/// Until one is.
pub async fn typing() {
    let _ = TYPING.subscribe().wait_for(|typing| *typing).await;
}

/// The pure rule. `focused` is the last focus report (`None` when the
/// terminal never sent one), `idle` the time since the last key.
pub fn classify(focused: Option<bool>, idle: Duration, away_after: Duration) -> Presence {
    let recent = idle < RECENT_KEY;
    if idle >= away_after {
        return Presence::Away;
    }
    match focused {
        Some(true) => Presence::Present,
        Some(false) if recent => Presence::Present,
        Some(false) => Presence::Away,
        None if recent => Presence::Present,
        None => Presence::Idle,
    }
}

/// Whether a question open for `waited` will get no answer: it had its
/// `patience`, and no key came for as long as "just active" lasts. Someone
/// who is typing, or was a moment ago, is never cut off.
pub fn nobody_answers(waited: Duration, idle: Duration, patience: Duration) -> bool {
    waited >= patience && idle >= RECENT_KEY.min(patience)
}

// ── This process's terminal ─────────────────────────────────────────────

/// 0 unknown, 1 focused, 2 unfocused.
static FOCUS: AtomicU8 = AtomicU8::new(0);
/// Milliseconds since the Unix epoch of the last key (0 = since start).
static LAST_KEY_MS: AtomicI64 = AtomicI64::new(0);
static STARTED_MS: AtomicI64 = AtomicI64::new(0);
/// When focus last changed (ms since epoch), for "came back" detection.
static FOCUS_CHANGED_MS: AtomicI64 = AtomicI64::new(0);
static AWAY_AFTER_SECS: AtomicU64 = AtomicU64::new(600);
/// Focus reporting is on (to turn off on every exit path).
static REPORTING: AtomicBool = AtomicBool::new(false);
/// Bumped on every focus change and on the first key after an idle
/// stretch: watchers compare it to notice a return.
static RETURNS: AtomicU64 = AtomicU64::new(0);
/// How long the user was gone before the last return, in ms.
static LAST_AWAY_MS: AtomicI64 = AtomicI64::new(0);

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn started_ms() -> i64 {
    let s = STARTED_MS.load(Ordering::Relaxed);
    if s != 0 {
        return s;
    }
    let now = now_ms();
    let _ = STARTED_MS.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    STARTED_MS.load(Ordering::Relaxed)
}

/// `missions.awayAfterSecs` (and the test override).
pub fn set_away_after(secs: u64) {
    AWAY_AFTER_SECS.store(secs.max(1), Ordering::Relaxed);
}

pub fn away_after() -> Duration {
    Duration::from_secs(AWAY_AFTER_SECS.load(Ordering::Relaxed))
}

/// A key arrived (any input path).
pub fn note_key() {
    let now = now_ms();
    let before = LAST_KEY_MS.swap(now, Ordering::Relaxed);
    let last = if before == 0 { started_ms() } else { before };
    // The first key after a long stretch is a return, like focus-in.
    let stretch = RECENT_KEY.min(away_after()).as_millis() as i64;
    if now - last >= stretch {
        let unfocused = match (FOCUS.load(Ordering::Relaxed), FOCUS_CHANGED_MS.load(Ordering::Relaxed)) {
            (2, at) if at != 0 => now - at,
            _ => 0,
        };
        // A focus-in already counted this return; the key only extends it.
        if FOCUS.load(Ordering::Relaxed) != 1 || since_focus_ms(now) > stretch {
            LAST_AWAY_MS.store((now - last).max(unfocused), Ordering::Relaxed);
            RETURNS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The terminal reported focus in (`true`) or out.
pub fn set_focused(focused: bool) {
    let code = if focused { 1 } else { 2 };
    let now = now_ms();
    let before = FOCUS.swap(code, Ordering::Relaxed);
    if before != code {
        let changed = FOCUS_CHANGED_MS.swap(now, Ordering::Relaxed);
        if focused {
            // Gone for as long as the terminal was unfocused, or idle,
            // whichever is longer.
            let unfocused = if before == 2 && changed != 0 { now - changed } else { 0 };
            let last = LAST_KEY_MS.load(Ordering::Relaxed);
            let idle = now - if last == 0 { started_ms() } else { last };
            LAST_AWAY_MS.store(unfocused.max(idle).max(0), Ordering::Relaxed);
            RETURNS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub fn focused() -> Option<bool> {
    match FOCUS.load(Ordering::Relaxed) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// Time since the last key (since start when none came yet).
pub fn idle() -> Duration {
    let last = LAST_KEY_MS.load(Ordering::Relaxed);
    let last = if last == 0 { started_ms() } else { last };
    Duration::from_millis((now_ms() - last).max(0) as u64)
}

/// Since focus last changed, when it ever did.
pub fn since_focus_change() -> Option<Duration> {
    let at = FOCUS_CHANGED_MS.load(Ordering::Relaxed);
    (at != 0).then(|| Duration::from_millis((now_ms() - at).max(0) as u64))
}

fn since_focus_ms(now: i64) -> i64 {
    let at = FOCUS_CHANGED_MS.load(Ordering::Relaxed);
    if at == 0 { i64::MAX } else { now - at }
}

/// How long the user was gone before they last came back.
pub fn last_away() -> Duration {
    Duration::from_millis(LAST_AWAY_MS.load(Ordering::Relaxed).max(0) as u64)
}

/// A counter that moves when the user comes back (focus in, or the first
/// key after an idle stretch).
pub fn returns() -> u64 {
    RETURNS.load(Ordering::Relaxed)
}

/// The user at this terminal, now.
pub fn local() -> Presence {
    // Unit tests run for many minutes without a key: present unless a
    // test put the signals in a known state.
    #[cfg(test)]
    if !TEST_SET.load(Ordering::Relaxed) {
        return Presence::Present;
    }
    classify(focused(), idle(), away_after())
}

#[cfg(test)]
static TEST_SET: AtomicBool = AtomicBool::new(false);

/// Test hook: put the local signals in a known state.
pub fn set_for_tests(focused: Option<bool>, idle: Duration) {
    #[cfg(test)]
    TEST_SET.store(true, Ordering::Relaxed);
    FOCUS.store(
        match focused {
            Some(true) => 1,
            Some(false) => 2,
            None => 0,
        },
        Ordering::Relaxed,
    );
    LAST_KEY_MS.store(now_ms() - idle.as_millis() as i64, Ordering::Relaxed);
}

// ── Focus reporting on the terminal ─────────────────────────────────────

/// Ask the terminal for focus reports (`CSI ?1004h`). Terminals without
/// them ignore it; every input path already consumes the reports whole.
pub fn enable_reporting() {
    if crate::bottom::plain() || !std::io::stdin().is_terminal() {
        return;
    }
    if std::env::var_os("MECCHA_NO_FOCUS_REPORTS").is_some() {
        return;
    }
    if !REPORTING.swap(true, Ordering::SeqCst) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b"\x1b[?1004h");
        let _ = out.flush();
    }
}

/// Turn focus reports off (exit, suspend, a child program that owns the
/// terminal). Safe to call when they are off.
pub fn disable_reporting() {
    let seq = off_sequence();
    if !seq.is_empty() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(seq.as_bytes());
        let _ = out.flush();
    }
}

/// The bytes that turn reporting off when it is on (for
/// `input::restore_terminal`, which writes one sequence).
pub fn off_sequence() -> &'static str {
    if REPORTING.swap(false, Ordering::SeqCst) {
        "\x1b[?1004l"
    } else {
        ""
    }
}

/// Focus reporting is on.
pub fn reporting() -> bool {
    REPORTING.load(Ordering::SeqCst)
}

/// Run `f` with focus reports off (an editor or shell owns the terminal),
/// then turn them back on if they were.
pub fn suspended<T>(f: impl FnOnce() -> T) -> T {
    let was = reporting();
    disable_reporting();
    let out = f();
    if was {
        enable_reporting();
    }
    out
}

/// Focus report parsed from a CSI sequence's parameters and final byte:
/// `CSI I` (in) and `CSI O` (out), with no parameters.
pub fn focus_report(params: &str, final_byte: u8) -> Option<bool> {
    if !params.is_empty() {
        return None;
    }
    match final_byte {
        b'I' => Some(true),
        b'O' => Some(false),
        _ => None,
    }
}

// ── Remote presence (in the daemon) ─────────────────────────────────────

/// Presence reported by attached clients, by connection id, with when it
/// was reported. A client that goes away drops its entry.
static REMOTE: Mutex<Option<HashMap<u64, (Presence, Instant)>>> = Mutex::new(None);

pub fn set_remote(client: u64, presence: Option<Presence>) {
    let mut guard = REMOTE.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    match presence {
        Some(p) => {
            map.insert(client, (p, Instant::now()));
        }
        None => {
            map.remove(&client);
        }
    }
}

/// The most present of the attached clients (`None` with no reports).
/// A report older than an hour is treated as stale: the client stopped
/// reporting.
pub fn remote() -> Option<Presence> {
    let guard = REMOTE.lock().unwrap_or_else(|p| p.into_inner());
    most_present(guard.as_ref()?.values().map(|(p, at)| (*p, at.elapsed())))
}

/// The most present of several reports, ignoring ones older than an hour.
pub fn most_present(reports: impl Iterator<Item = (Presence, Duration)>) -> Option<Presence> {
    reports.filter(|(_, age)| *age < Duration::from_secs(3600)).map(|(p, _)| p).min()
}

/// Whether a question asked now gets the attended deadline: `unattended`
/// is the run's own flag (headless, daemon, a charter marked unattended).
/// An interactive run asks its own terminal; a daemon run asks its attached
/// clients. A charter marked unattended stays unattended.
pub fn attended_for_question(run_unattended: bool, charter_unattended: bool, in_daemon: bool) -> bool {
    attended_with(local(), remote(), run_unattended, charter_unattended, in_daemon)
}

/// The pure rule behind [`attended_for_question`].
pub fn attended_with(local: Presence, remote: Option<Presence>, run_unattended: bool, charter_unattended: bool, in_daemon: bool) -> bool {
    if charter_unattended {
        return false;
    }
    if run_unattended {
        return in_daemon && remote.map(Presence::attended).unwrap_or(false);
    }
    local.attended()
}

#[cfg(test)]
mod tests {
    use super::*;

    const AWAY: Duration = DEFAULT_AWAY_AFTER;

    #[test]
    fn questions_get_the_attended_window_only_with_someone_present() {
        use Presence::*;
        // The REPL: present or idle near the terminal is attended; away is not.
        assert!(attended_with(Present, None, false, false, false));
        assert!(attended_with(Idle, None, false, false, false));
        assert!(!attended_with(Away, None, false, false, false));
        // A charter marked unattended stays unattended.
        assert!(!attended_with(Present, Some(Present), false, true, false));
        // Headless runs are unattended; a daemon mission is attended while
        // an attached client reports someone present.
        assert!(!attended_with(Present, None, true, false, false));
        assert!(!attended_with(Present, None, true, false, true));
        assert!(attended_with(Away, Some(Present), true, false, true));
        assert!(!attended_with(Present, Some(Away), true, false, true));
    }

    #[test]
    fn presence_follows_focus_and_key_idle_time() {
        let s = Duration::from_secs;
        // Focused: present until away_after.
        assert_eq!(classify(Some(true), s(5), AWAY), Presence::Present);
        assert_eq!(classify(Some(true), s(599), AWAY), Presence::Present);
        assert_eq!(classify(Some(true), s(600), AWAY), Presence::Away);
        // Unfocused: present only while a key is recent.
        assert_eq!(classify(Some(false), s(30), AWAY), Presence::Present);
        assert_eq!(classify(Some(false), s(121), AWAY), Presence::Away);
        // No focus reports: key idle time alone.
        assert_eq!(classify(None, s(30), AWAY), Presence::Present);
        assert_eq!(classify(None, s(300), AWAY), Presence::Idle);
        assert_eq!(classify(None, s(900), AWAY), Presence::Away);
        // A test override of away_after.
        assert_eq!(classify(Some(true), s(2), s(1)), Presence::Away);
        assert!(Presence::Idle.attended() && !Presence::Away.attended());
    }

    #[test]
    fn a_question_is_given_up_only_when_its_time_is_over_and_the_keys_are_quiet() {
        let s = Duration::from_secs;
        assert!(!nobody_answers(s(299), s(299), s(300)), "it still has time");
        assert!(!nobody_answers(s(900), s(5), s(300)), "they are typing");
        assert!(!nobody_answers(s(900), s(119), s(300)), "they just were");
        assert!(nobody_answers(s(300), s(300), s(300)));
        // A short limit does not wait longer than itself.
        assert!(nobody_answers(s(3), s(3), s(3)) && !nobody_answers(s(3), s(1), s(3)));
    }

    #[test]
    fn focus_reports_parse_only_bare_sequences() {
        assert_eq!(focus_report("", b'I'), Some(true));
        assert_eq!(focus_report("", b'O'), Some(false));
        assert_eq!(focus_report("1", b'I'), None);
        assert_eq!(focus_report("", b'A'), None);
    }

    #[test]
    fn remote_presence_is_the_most_present_client() {
        let s = Duration::from_secs;
        let reports = [(Presence::Away, s(5)), (Presence::Present, s(10))];
        assert_eq!(most_present(reports.into_iter()), Some(Presence::Present));
        assert_eq!(most_present([(Presence::Away, s(5))].into_iter()), Some(Presence::Away));
        // A client that stopped reporting an hour ago does not count.
        assert_eq!(most_present([(Presence::Present, s(4000))].into_iter()), None);
        // Charter unattended always wins.
        assert!(!attended_for_question(false, true, false));
        // Headless (-p) outside the daemon is never attended.
        assert!(!attended_for_question(true, false, false));
    }
}
