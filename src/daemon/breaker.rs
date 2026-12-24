//! Provider circuit breaker. Consecutive connection failures and 5xx answers
//! open the circuit for that endpoint; while it is open, daemon agents stop
//! retrying and park on the `provider` wake-up instead of burning attempts.
//! After a cool-down a single cheap probe (half-open) decides: an answer
//! closes the circuit and wakes the parked agents, a failure reopens it with
//! a longer cool-down. Authentication and other request errors never trip
//! it: they are not outages.
//!
//! Every process records outcomes (the provider calls [`record`]); only an
//! endpoint the daemon enforces ([`enforce`]) stops retries while open, so
//! interactive sessions keep their own retry behaviour.

use crate::provider::ProviderError;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

pub const DEFAULT_THRESHOLD: u32 = 5;
pub const DEFAULT_COOLDOWN_SECS: u64 = 30;
pub const MAX_COOLDOWN_SECS: u64 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Closed,
    Open,
    /// The cool-down passed; one probe is deciding.
    HalfOpen,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Closed => "closed",
            State::Open => "open",
            State::HalfOpen => "half-open",
        }
    }
}

/// One endpoint's breaker (pure: time is passed in, in seconds of
/// [`super::mono_secs`], which the wall clock jumping cannot move).
#[derive(Clone, Debug)]
pub struct Breaker {
    pub state: State,
    pub consecutive: u32,
    pub opened_at: i64,
    pub cooldown: u64,
    pub threshold: u32,
    pub base_cooldown: u64,
    pub last_error: String,
    /// The daemon stops retries while this circuit is open.
    pub enforced: bool,
}

impl Breaker {
    pub fn new(threshold: u32, cooldown: u64) -> Self {
        Self {
            state: State::Closed,
            consecutive: 0,
            opened_at: 0,
            cooldown,
            threshold: threshold.max(1),
            base_cooldown: cooldown.max(1),
            last_error: String::new(),
            enforced: false,
        }
    }

    pub fn success(&mut self) {
        self.state = State::Closed;
        self.consecutive = 0;
        self.cooldown = self.base_cooldown;
    }

    pub fn failure(&mut self, now: i64, error: &str) {
        self.consecutive += 1;
        self.last_error = error.to_string();
        match self.state {
            State::HalfOpen => self.reopen(now, true),
            State::Closed if self.consecutive >= self.threshold => self.reopen(now, false),
            _ => {}
        }
    }

    fn reopen(&mut self, now: i64, longer: bool) {
        if longer {
            self.cooldown = (self.cooldown * 2).min(MAX_COOLDOWN_SECS);
        }
        self.state = State::Open;
        self.opened_at = now;
    }

    /// Open and cooled down: move to half-open and let one probe through.
    pub fn take_probe(&mut self, now: i64) -> bool {
        if self.state == State::Open && now - self.opened_at >= self.cooldown as i64 {
            self.state = State::HalfOpen;
            return true;
        }
        false
    }

    pub fn probe_result(&mut self, now: i64, ok: bool) {
        if ok {
            self.success();
        } else {
            self.reopen(now, true);
        }
    }
}

/// Whether this error is an outage (trips the breaker) rather than a
/// problem with the request or the credentials.
pub fn is_outage(err: &ProviderError) -> bool {
    match err {
        ProviderError::Connect(_) | ProviderError::Network(_) | ProviderError::Stream(_) => true,
        ProviderError::Http { status, .. } => *status >= 500,
        ProviderError::Invalid(_) | ProviderError::Overflow { .. } => false,
    }
}

static BREAKERS: Mutex<Option<HashMap<String, Breaker>>> = Mutex::new(None);
static THRESHOLD: AtomicU32 = AtomicU32::new(DEFAULT_THRESHOLD);
static COOLDOWN: AtomicU64 = AtomicU64::new(DEFAULT_COOLDOWN_SECS);

fn key(base_url: &str) -> String {
    base_url.trim_end_matches('/').to_string()
}

fn with<R>(base_url: &str, f: impl FnOnce(&mut Breaker) -> R) -> R {
    let mut guard = BREAKERS.lock().unwrap_or_else(|p| p.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let breaker = map
        .entry(key(base_url))
        .or_insert_with(|| Breaker::new(THRESHOLD.load(Ordering::SeqCst), COOLDOWN.load(Ordering::SeqCst)));
    f(breaker)
}

/// Daemon: enforce the breaker for this endpoint with these limits (the
/// count and state so far are kept).
pub fn enforce(base_url: &str, threshold: u32, cooldown_secs: u64) {
    THRESHOLD.store(threshold.max(1), Ordering::SeqCst);
    COOLDOWN.store(cooldown_secs.max(1), Ordering::SeqCst);
    with(base_url, |b| {
        b.threshold = threshold.max(1);
        b.base_cooldown = cooldown_secs.max(1);
        if b.state == State::Closed {
            b.cooldown = b.base_cooldown;
        }
        b.enforced = true;
    });
}

/// Reset one endpoint's breaker with these limits (not enforced).
pub fn configure(base_url: &str, threshold: u32, cooldown_secs: u64) {
    with(base_url, |b| *b = Breaker::new(threshold, cooldown_secs));
}

/// The provider reports each attempt's outcome here.
pub fn record(base_url: &str, outcome: Result<(), &ProviderError>) {
    match outcome {
        Ok(()) => with(base_url, Breaker::success),
        Err(err) if is_outage(err) => with(base_url, |b| b.failure(super::mono_secs(), &err.to_string())),
        Err(_) => {}
    }
}

pub fn state(base_url: &str) -> State {
    with(base_url, |b| b.state)
}

pub fn snapshot(base_url: &str) -> Breaker {
    with(base_url, |b| b.clone())
}

/// Should a model call stop retrying now? Only for an endpoint the daemon
/// enforces, only while its circuit is not closed.
pub fn gate_open(base_url: &str) -> bool {
    with(base_url, |b| b.enforced && b.state != State::Closed)
}

/// The last call to this endpoint failed as an outage: open its circuit now,
/// whatever the count. A turn that ended on it is a server that is away, not
/// a crash of the mission. Returns whether it was one.
pub fn trip(base_url: &str) -> bool {
    with(base_url, |b| {
        if b.consecutive == 0 {
            return b.state != State::Closed;
        }
        if b.state == State::Closed {
            b.reopen(super::mono_secs(), false);
        }
        true
    })
}

/// Probe the endpoint when its cool-down passed. Any HTTP answer below 500
/// counts as up (the server is there and talking), so the probe costs no
/// tokens. Returns the state afterwards.
pub async fn probe_if_due(base_url: &str) -> State {
    if !with(base_url, |b| b.take_probe(super::mono_secs())) {
        return state(base_url);
    }
    let ok = probe(base_url).await;
    with(base_url, |b| b.probe_result(super::mono_secs(), ok));
    state(base_url)
}

pub async fn probe(base_url: &str) -> bool {
    let Ok(client) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(10)).build() else {
        return false;
    };
    match client.get(base_url).send().await {
        Ok(response) => response.status().as_u16() < 500,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_outages_open_then_a_probe_decides() {
        let mut b = Breaker::new(3, 30);
        b.failure(0, "refused");
        b.failure(1, "refused");
        assert_eq!(b.state, State::Closed);
        b.success();
        b.failure(2, "refused");
        b.failure(3, "refused");
        assert_eq!(b.state, State::Closed, "a success in between resets the count");
        b.failure(4, "refused");
        assert_eq!(b.state, State::Open);
        assert!(!b.take_probe(20), "still cooling down");
        assert!(b.take_probe(34));
        assert_eq!(b.state, State::HalfOpen);
        // A failed probe reopens with a longer cool-down.
        b.probe_result(34, false);
        assert_eq!((b.state, b.cooldown), (State::Open, 60));
        assert!(!b.take_probe(80));
        assert!(b.take_probe(94));
        b.probe_result(94, true);
        assert_eq!((b.state, b.consecutive, b.cooldown), (State::Closed, 0, 30));
    }

    #[test]
    fn cooldowns_are_capped() {
        let mut b = Breaker::new(1, 400);
        b.failure(0, "x");
        b.take_probe(400);
        b.probe_result(400, false);
        assert_eq!(b.cooldown, MAX_COOLDOWN_SECS);
    }

    #[test]
    fn auth_and_request_errors_never_trip_it() {
        let http = |status| ProviderError::Http { status, body: String::new(), retryable: false, retry_after: None };
        assert!(!is_outage(&http(401)));
        assert!(!is_outage(&http(403)));
        assert!(!is_outage(&http(429)));
        assert!(!is_outage(&http(400)));
        assert!(is_outage(&http(503)));
        assert!(is_outage(&ProviderError::Connect("refused".into())));
        let url = "http://breaker-auth-test.invalid";
        configure(url, 1, 30);
        record(url, Err(&http(401)));
        assert_eq!(state(url), State::Closed);
        record(url, Err(&http(502)));
        assert_eq!(state(url), State::Open);
    }
}
