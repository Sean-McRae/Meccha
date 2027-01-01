//! Chrome DevTools Protocol client over any byte stream pair; in practice
//! Chrome's `--remote-debugging-pipe` (Chrome reads commands on fd 3 and
//! writes responses and events on fd 4, each message one JSON object
//! terminated by a NUL byte).
//!
//! # The one rule this module exists to enforce
//!
//! The contract learned it the hard way: its CDP library ran event callbacks inline
//! on the single task that reads the socket, so an event handler that sent a
//! command and awaited the answer deadlocked the whole connection (the
//! answer could not be read until the handler returned). Here that cannot
//! happen by construction:
//!
//! - One **reader task** reads frames, resolves pending command futures and
//!   copies each event into the channels of matching subscribers. It never
//!   awaits anything but the next read, never runs user code, and never
//!   blocks on a slow subscriber (channels are unbounded; a subscriber that
//!   stops reading only grows its own queue, and dropping its [`EventStream`]
//!   unsubscribes it).
//! - One **writer task** owns the write half, so a full pipe never stalls
//!   the reader either.
//! - Consumers handle events on their own tasks: `while let Some(ev) =
//!   stream.recv().await { client.send(..).await }` is always safe.
//!
//! Every command has a deadline ([`CdpClient::send`] uses the client's
//! default, [`CdpClient::send_timeout`] takes one). A command that times out
//! is forgotten; its late answer, if any, is discarded, and later commands
//! are unaffected. When the stream ends (the browser exited or closed the
//! pipe) every pending command fails with [`CdpError::Closed`], every event
//! stream ends (`recv` returns `None`) and every later `send` fails at once.
//!
//! Sessions: with flattened target attachment (`Target.setAutoAttach` or
//! `Target.attachToTarget` with `flatten: true`) every tab, OOPIF and worker
//! speaks over this one connection, distinguished by `sessionId`. Pass the
//! session id to `send` to address a target, `None` for the browser itself;
//! filter event streams by session with [`EventFilter::session`].

use super::cursor::Cursor;
use super::input::press::Gates;
use super::input::together::{Goes, Hand, Together, Up, PATIENCE};
use futures_util::Stream;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// A flattened CDP session id (`Target.attachedToTarget.sessionId`).
pub type SessionId = String;

/// Default per-command deadline: browser-use's `BROWSER_USE_CDP_TIMEOUT_S`
/// default, generous for screenshots and PDFs on heavy pages.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a CDP command failed.
#[derive(Debug, Clone, thiserror::Error)]
pub enum CdpError {
    /// Chrome answered with a protocol error (bad params, no such node, ...).
    #[error("{method}: {message} (CDP error {code})")]
    Protocol {
        method: String,
        code: i64,
        message: String,
        data: Option<Box<Value>>,
    },
    /// No answer within the deadline. The command may still have taken
    /// effect in the browser (a click that opened a dialog).
    #[error("{method}: no response from the browser within {timeout:?}")]
    Timeout { method: String, timeout: Duration },
    /// The connection is gone: the browser exited, crashed or was closed.
    #[error("browser connection closed: {0}")]
    Closed(String),
    /// Not sent: a press the gate did not let through, and why.
    #[error("{0}")]
    Refused(String),
}

impl CdpError {
    pub fn is_timeout(&self) -> bool {
        matches!(self, CdpError::Timeout { .. })
    }
    pub fn is_closed(&self) -> bool {
        matches!(self, CdpError::Closed(_))
    }
    pub fn is_refused(&self) -> bool {
        matches!(self, CdpError::Refused(_))
    }
}

/// One CDP event as Chrome sent it.
#[derive(Debug, Clone)]
pub struct Event {
    /// `Domain.event`, e.g. `Page.lifecycleEvent`.
    pub method: String,
    pub params: Value,
    /// The flattened session the event came from; `None` for browser-level
    /// events (e.g. `Target.targetCreated` on the root connection).
    pub session_id: Option<SessionId>,
}

/// Which sessions an [`EventFilter`] accepts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SessionScope {
    /// Events from every session and the browser.
    #[default]
    Any,
    /// Only browser-level events (no session id).
    Browser,
    /// Only events from this session.
    Session(SessionId),
}

/// Selects events for [`CdpClient::subscribe`]. Method patterns are exact
/// names (`Page.loadEventFired`) or a domain wildcard (`Network.*`); an empty
/// pattern list accepts every method.
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    methods: Vec<String>,
    scope: SessionScope,
}

impl EventFilter {
    /// Every event from every session.
    pub fn any() -> Self {
        Self::default()
    }
    /// One method or domain wildcard (`"Page.lifecycleEvent"`, `"Target.*"`).
    pub fn method(pattern: impl Into<String>) -> Self {
        Self::any().and_method(pattern)
    }
    /// Several methods or wildcards.
    pub fn methods<I, S>(patterns: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            methods: patterns.into_iter().map(Into::into).collect(),
            scope: SessionScope::Any,
        }
    }
    /// Add another accepted method or wildcard.
    pub fn and_method(mut self, pattern: impl Into<String>) -> Self {
        self.methods.push(pattern.into());
        self
    }
    /// Only events from this session.
    pub fn session(mut self, session_id: impl Into<SessionId>) -> Self {
        self.scope = SessionScope::Session(session_id.into());
        self
    }
    /// Only browser-level events.
    pub fn browser_level(mut self) -> Self {
        self.scope = SessionScope::Browser;
        self
    }
    pub fn scope(&self) -> &SessionScope {
        &self.scope
    }

    pub fn matches(&self, event: &Event) -> bool {
        let scope_ok = match &self.scope {
            SessionScope::Any => true,
            SessionScope::Browser => event.session_id.is_none(),
            SessionScope::Session(id) => event.session_id.as_deref() == Some(id.as_str()),
        };
        scope_ok
            && (self.methods.is_empty()
                || self.methods.iter().any(|p| method_matches(p, &event.method)))
    }
}

fn method_matches(pattern: &str, method: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => method.starts_with(prefix),
        None => pattern == method,
    }
}

struct Subscriber {
    id: u64,
    filter: EventFilter,
    tx: mpsc::UnboundedSender<Event>,
}

struct Pending {
    method: String,
    session: Option<String>,
    tx: oneshot::Sender<Result<Value, CdpError>>,
}

#[derive(Default)]
struct State {
    pending: HashMap<u64, Pending>,
    subscribers: Vec<Subscriber>,
    /// Set once, when the connection ends; later sends fail with it.
    closed: Option<String>,
}

struct Inner {
    next_id: AtomicU64,
    next_sub: AtomicU64,
    /// Never held across an await.
    state: Mutex<State>,
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    closed_tx: watch::Sender<bool>,
    default_timeout: Duration,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Extra words about why the connection ended (e.g. the exit status),
    /// added by whoever watches the process.
    exit_note: Mutex<Option<String>>,
    cursor: OnceLock<Weak<Cursor>>,
    /// Told of all that is done in a browser with a window.
    acts: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// Looks at what is pressed before it is.
    gates: Arc<Gates>,
    /// Who holds what in a tab, and the tab a session belongs to.
    together: Together,
    #[allow(clippy::type_complexity)]
    tab_of: OnceLock<Box<dyn Fn(&str) -> Option<String> + Send + Sync>>,
    /// Milliseconds every answer comes later, for tests of a slow machine.
    late: AtomicU64,
}

impl Inner {
    fn closed_message(&self, reason: &str) -> String {
        match self.exit_note.lock().unwrap().as_deref() {
            Some(note) => format!("{reason} ({note})"),
            None => reason.to_string(),
        }
    }

    /// End the connection: fail pending commands, end event streams.
    fn shut(&self, reason: &str) {
        let (pending, subs) = {
            let mut st = self.state.lock().unwrap();
            if st.closed.is_some() {
                return;
            }
            st.closed = Some(reason.to_string());
            (
                std::mem::take(&mut st.pending),
                std::mem::take(&mut st.subscribers),
            )
        };
        let msg = self.closed_message(reason);
        for (_, p) in pending {
            let _ = p.tx.send(Err(CdpError::Closed(msg.clone())));
        }
        drop(subs); // dropping the senders ends every EventStream
        self.closed_tx.send_replace(true);
    }

    /// A tab or frame is gone, and Chrome answers nothing that was asked of
    /// it. What closes itself at a press has had the press.
    fn left(&self, sid: &str) {
        let asked: Vec<Pending> = {
            let mut st = self.state.lock().unwrap();
            let ids: Vec<u64> = st.pending.iter().filter(|(_, p)| p.session.as_deref() == Some(sid)).map(|(id, _)| *id).collect();
            ids.iter().filter_map(|id| st.pending.remove(id)).collect()
        };
        for p in asked {
            let said = if p.method.starts_with("Input.") {
                Ok(json!({}))
            } else {
                Err(CdpError::Protocol { method: p.method, code: -32001, message: "Session with given id not found.".into(), data: None })
            };
            let _ = p.tx.send(said);
        }
    }

    fn dispatch(&self, message: Value) {
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            let pending = self.state.lock().unwrap().pending.remove(&id);
            // No entry: the caller timed out or gave up; drop the answer.
            if let Some(p) = pending {
                let result = match message.get("error") {
                    Some(err) => Err(CdpError::Protocol {
                        method: p.method,
                        code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                        message: err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown error")
                            .to_string(),
                        data: err.get("data").cloned().map(Box::new),
                    }),
                    None => Ok(message.get("result").cloned().unwrap_or(json!({}))),
                };
                let _ = p.tx.send(result);
            }
            return;
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return;
        };
        let event = Event {
            method: method.to_string(),
            params: message.get("params").cloned().unwrap_or(Value::Null),
            session_id: message
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
        if event.method == "Target.detachedFromTarget" {
            if let Some(sid) = event.params.get("sessionId").and_then(Value::as_str) {
                self.left(sid);
            }
        }
        // A new document knows of no key that was pressed before it.
        if event.method == "Page.frameNavigated" && event.params.pointer("/frame/parentId").is_none() {
            if let Some(tab) = self.tab_of.get().zip(event.session_id.as_deref()).and_then(|(tab_of, sid)| tab_of(sid)) {
                self.together.anew(&tab);
            }
        }
        let mut st = self.state.lock().unwrap();
        // Unbounded sends never wait; a failed send means the stream was
        // dropped, so forget that subscriber.
        st.subscribers.retain(|s| {
            if s.tx.is_closed() {
                return false;
            }
            if s.filter.matches(&event) {
                return s.tx.send(event.clone()).is_ok();
            }
            true
        });
    }
}

/// A CDP connection. Cheap to clone; all clones share one connection.
#[derive(Clone)]
pub struct CdpClient {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for CdpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdpClient")
            .field("closed", &self.close_reason())
            .finish()
    }
}

/// Removes a pending entry if the send future is dropped or times out.
struct PendingGuard {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.inner.state.lock() {
            st.pending.remove(&self.id);
        }
    }
}

/// A command on its way: written, not yet answered. Dropping it forgets the
/// answer, not the command.
pub(crate) struct Sent {
    guard: PendingGuard,
    rx: oneshot::Receiver<Result<Value, CdpError>>,
}

impl Sent {
    pub(crate) async fn answer(self, method: &str, timeout: Duration) -> Result<Value, CdpError> {
        let answered = tokio::time::timeout(timeout, self.rx).await;
        let late = self.guard.inner.late.load(Ordering::Relaxed);
        if late > 0 {
            tokio::time::sleep(Duration::from_millis(late)).await;
        }
        match answered {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CdpError::Closed(CdpClient { inner: self.guard.inner.clone() }.closed_text())),
            Err(_) => Err(CdpError::Timeout {
                method: method.to_string(),
                timeout,
            }),
        }
    }
}

impl CdpClient {
    /// Start a client over a reader (Chrome's fd 4) and a writer (Chrome's
    /// fd 3) with [`DEFAULT_COMMAND_TIMEOUT`]. Spawns the reader and writer
    /// tasks on the current tokio runtime.
    pub fn connect<R, W>(reader: R, writer: W) -> CdpClient
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_with_timeout(reader, writer, DEFAULT_COMMAND_TIMEOUT)
    }

    /// [`CdpClient::connect`] with a different default command deadline.
    pub fn connect_with_timeout<R, W>(reader: R, writer: W, default_timeout: Duration) -> CdpClient
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out_tx, out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (closed_tx, _) = watch::channel(false);
        let inner = Arc::new(Inner {
            next_id: AtomicU64::new(1),
            next_sub: AtomicU64::new(1),
            state: Mutex::new(State::default()),
            outgoing: out_tx,
            closed_tx,
            default_timeout,
            tasks: Mutex::new(Vec::new()),
            exit_note: Mutex::new(None),
            cursor: OnceLock::new(),
            acts: OnceLock::new(),
            gates: Arc::default(),
            together: Together::default(),
            tab_of: OnceLock::new(),
            late: AtomicU64::new(0),
        });
        let reader_task = tokio::spawn(read_loop(reader, Arc::downgrade(&inner)));
        let writer_task = tokio::spawn(write_loop(writer, out_rx, Arc::downgrade(&inner)));
        inner
            .tasks
            .lock()
            .unwrap()
            .extend([reader_task, writer_task]);
        CdpClient { inner }
    }

    /// The deadline [`CdpClient::send`] uses.
    pub fn default_timeout(&self) -> Duration {
        self.inner.default_timeout
    }

    /// Send a command and wait for its result with the default deadline.
    /// `session_id` addresses a flattened target session; `None` is the
    /// browser. `params` may be `Value::Null` for a command without any.
    pub async fn send(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
    ) -> Result<Value, CdpError> {
        self.send_timeout(method, params, session_id, self.inner.default_timeout)
            .await
    }

    /// Send a command with an explicit deadline.
    pub async fn send_timeout(
        &self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, CdpError> {
        if method.starts_with("Input.dispatch") {
            self.once_free(method, &params, session_id).await?;
            self.inner.gates.before(self, method, &params, session_id).await.map_err(CdpError::Refused)?;
        }
        // A visible window's cursor follows the input and is not in pictures.
        let _covered = match self.cursor() {
            Some(c) => c.before(method, &params, session_id).await,
            None => None,
        };
        self.begin(method, params, session_id)?.answer(method, timeout).await
    }

    /// Press a button and let it go `held` later, however long the page takes
    /// to answer the press: on a busy one it could draw something else under
    /// the pointer meanwhile, and the click would be lost. Nobody waits longer
    /// than `patience`; a page that a dialog stops answers neither. Gives
    /// whether both were answered.
    pub(crate) async fn press_and_release(&self, down: Value, up: Value, held: Duration, session_id: &str, patience: Duration) -> Result<bool, CdpError> {
        const MOUSE: &str = "Input.dispatchMouseEvent";
        let sid = Some(session_id);
        let mut sent = Vec::new();
        let mut covered = Vec::new();
        for event in [down, up] {
            if !sent.is_empty() {
                tokio::time::sleep(held).await;
            }
            self.once_free(MOUSE, &event, sid).await?;
            self.inner.gates.before(self, MOUSE, &event, sid).await.map_err(CdpError::Refused)?;
            if let Some(c) = self.cursor() {
                covered.push(c.before(MOUSE, &event, sid).await);
            }
            sent.push(self.begin(MOUSE, event, sid)?);
        }
        let mut answered = true;
        let until = tokio::time::Instant::now() + patience;
        for s in sent {
            match s.answer(MOUSE, until.saturating_duration_since(tokio::time::Instant::now())).await {
                Err(e) if !e.is_timeout() => return Err(e),
                r => answered &= r.is_ok(),
            }
        }
        Ok(answered)
    }

    /// Send something nobody waits for an answer to: what is handed over in a
    /// row gets there in that row. No gate looks at it: whoever hands over
    /// input has settled what it may press.
    pub fn hand(&self, method: &str, params: Value, session_id: Option<&str>) -> Result<(), CdpError> {
        self.begin(method, params, session_id).map(drop)
    }

    /// [`Self::hand`] from the hands of an agent's order, in this tab: they
    /// work beside the calls of all. What they may not do now is an error that
    /// says why.
    pub fn hand_as(&self, hand: &Hand, tab: &str, method: &str, params: Value, session_id: &str) -> Result<(), CdpError> {
        self.inner.together.passes(Some(hand), tab, session_id, method, params, |goes| self.goes(goes, method, Some(session_id))).map(drop)
    }

    /// Who holds what in the tabs of this browser.
    pub fn together(&self) -> &Together {
        &self.inner.together
    }

    /// How to find the tab a session belongs to, that of a frame as well.
    pub(crate) fn tabs_by(&self, tab_of: impl Fn(&str) -> Option<String> + Send + Sync + 'static) {
        let _ = self.inner.tab_of.set(Box::new(tab_of));
    }

    fn tab_of(&self, method: &str, session_id: Option<&str>) -> Option<String> {
        self.inner.tab_of.get().filter(|_| method.starts_with("Input."))?(session_id?)
    }

    /// The button that is down in the tab of this session stands, or not.
    pub(crate) fn stands(&self, session_id: &str, stands: bool) {
        if let Some(tab) = self.tab_of("Input.dispatchMouseEvent", Some(session_id)) {
            self.inner.together.stands(&tab, stands);
        }
    }

    /// An input of `hand`'s whoever has the turn, and its answer: it only lets
    /// go of what is held, so no gate looks at it.
    pub(crate) async fn send_as(&self, hand: &Hand, method: &str, params: Value, session_id: &str, timeout: Duration) -> Result<Value, CdpError> {
        let Some(tab) = self.tab_of(method, Some(session_id)) else {
            return self.send_timeout(method, params, Some(session_id), timeout).await;
        };
        let sent = self.inner.together.passes(Some(hand), &tab, session_id, method, params, |goes| self.goes(goes, method, Some(session_id)))?;
        sent.answer(method, timeout).await
    }

    /// Only the keys of [`Self::let_go`].
    pub fn let_go_keys(&self, who: &str) {
        for Up { hand, tab, session, method, params } in self.inner.together.theirs(who) {
            if method == "Input.dispatchKeyEvent" {
                let _ = self.hand_as(&hand, &tab, method, params, &session);
            }
        }
    }

    /// This agent lets go of what it holds, in every tab.
    pub fn let_go(&self, who: &str) {
        for Up { hand, tab, session, method, params } in self.inner.together.theirs(who) {
            let _ = self.hand_as(&hand, &tab, method, params, &session);
        }
    }

    /// This agent is done with the browser: nothing of it stays, not its
    /// pointer either.
    pub fn leaves(&self, who: &str) {
        self.let_go(who);
        if let Some(c) = self.inner.cursor.get().and_then(Weak::upgrade) {
            c.leaves(who);
        }
        // What is still done to tidy up is nobody's.
        if self.together().whose_turn() == who {
            self.together().turn("");
        }
    }

    /// Until nobody else is in the way of this input, for a moment.
    async fn once_free(&self, method: &str, params: &Value, session_id: Option<&str>) -> Result<(), CdpError> {
        let Some(tab) = self.tab_of(method, session_id) else { return Ok(()) };
        let until = tokio::time::Instant::now() + PATIENCE;
        while let Err(why) = self.inner.together.free(&tab, method, params) {
            if tokio::time::Instant::now() >= until {
                return Err(CdpError::Refused(why));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    /// Write a command now; its answer is awaited apart. Commands reach a
    /// session in the order they were begun. The cursor is not told.
    pub(crate) fn begin(&self, method: &str, params: Value, session_id: Option<&str>) -> Result<Sent, CdpError> {
        match (self.tab_of(method, session_id), session_id) {
            (Some(tab), Some(sid)) => self.inner.together.passes(None, &tab, sid, method, params, |goes| self.goes(goes, method, Some(sid))),
            _ => self.write(method, params, session_id),
        }
    }

    fn goes(&self, goes: Goes, method: &str, session_id: Option<&str>) -> Result<Sent, CdpError> {
        match goes {
            Goes::On(params) => self.write(method, params, session_id),
            Goes::No(why) => Err(CdpError::Refused(why)),
            // As if the page had answered.
            Goes::Nowhere => {
                let (tx, rx) = oneshot::channel();
                let _ = tx.send(Ok(json!({})));
                Ok(Sent { guard: PendingGuard { inner: self.inner.clone(), id: self.inner.next_id.fetch_add(1, Ordering::Relaxed) }, rx })
            }
        }
    }

    fn write(&self, method: &str, params: Value, session_id: Option<&str>) -> Result<Sent, CdpError> {
        if let Some(acts) = self.inner.acts.get().filter(|_| method.starts_with("Input.")) {
            acts();
        }
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut st = self.inner.state.lock().unwrap();
            if let Some(reason) = &st.closed {
                return Err(CdpError::Closed(self.inner.closed_message(reason)));
            }
            st.pending.insert(
                id,
                Pending {
                    method: method.to_string(),
                    session: session_id.map(str::to_string),
                    tx,
                },
            );
        }
        let guard = PendingGuard {
            inner: self.inner.clone(),
            id,
        };
        let params = if params.is_null() { json!({}) } else { params };
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(sid) = session_id {
            msg["sessionId"] = Value::String(sid.to_string());
        }
        let mut bytes = serde_json::to_vec(&msg).expect("a JSON value always serializes");
        bytes.push(0);
        if self.inner.outgoing.send(bytes).is_err() {
            return Err(CdpError::Closed(self.closed_text()));
        }
        Ok(Sent { guard, rx })
    }

    /// The cursor drawn in this browser's window, if there is one.
    pub(crate) fn cursor(&self) -> Option<Arc<Cursor>> {
        Some(self.inner.cursor.get()?.upgrade()?.mine())
    }

    /// Called from here on before each input that is sent.
    pub(crate) fn on_input(&self, acts: impl Fn() + Send + Sync + 'static) {
        let _ = self.inner.acts.set(Box::new(acts));
    }

    /// Every answer from here on comes this much later. For tests: a machine
    /// that is busy, without having to make it so.
    #[doc(hidden)]
    pub fn answer_late(&self, by: Duration) {
        self.inner.late.store(by.as_millis() as u64, Ordering::Relaxed);
    }

    pub(crate) fn gates(&self) -> Arc<Gates> {
        self.inner.gates.clone()
    }

    pub(crate) fn set_cursor(&self, cursor: &Arc<Cursor>) {
        let _ = self.inner.cursor.set(Arc::downgrade(cursor));
    }

    /// Fire and forget: send a command on a spawned task and ignore its
    /// result. The template for anything that must react to an event
    /// without waiting (acknowledging a screencast frame, continuing a
    /// paused request).
    pub fn send_detached(&self, method: &str, params: Value, session_id: Option<&str>) {
        let client = self.clone();
        let method = method.to_string();
        let session = session_id.map(str::to_string);
        tokio::spawn(async move {
            let _ = client.send(&method, params, session.as_deref()).await;
        });
    }

    /// Subscribe to events. Subscribe *before* sending the command that
    /// triggers them, or the event may already have gone by.
    pub fn subscribe(&self, filter: EventFilter) -> EventStream {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.inner.next_sub.fetch_add(1, Ordering::Relaxed);
        {
            let mut st = self.inner.state.lock().unwrap();
            // On a closed connection the sender is dropped right here, so the
            // stream ends immediately.
            if st.closed.is_none() {
                st.subscribers.push(Subscriber { id, filter, tx });
            }
        }
        EventStream {
            rx,
            id,
            inner: Arc::downgrade(&self.inner),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.state.lock().unwrap().closed.is_some()
    }

    /// Why the connection ended, if it has.
    pub fn close_reason(&self) -> Option<String> {
        let reason = self.inner.state.lock().unwrap().closed.clone();
        reason.map(|r| self.inner.closed_message(&r))
    }

    /// Resolves once the connection has ended.
    pub async fn closed(&self) {
        let mut rx = self.inner.closed_tx.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                return;
            }
        }
    }

    /// Attach a note (such as the browser's exit status) to the reason
    /// later errors report.
    pub fn set_exit_note(&self, note: impl Into<String>) {
        *self.inner.exit_note.lock().unwrap() = Some(note.into());
    }

    /// End the connection locally: pending commands fail, streams end, the
    /// reader and writer tasks stop. Idempotent. Does not touch the
    /// browser process.
    pub fn close(&self, reason: &str) {
        self.inner.shut(reason);
        for task in self.inner.tasks.lock().unwrap().drain(..) {
            task.abort();
        }
    }

    /// Number of commands awaiting an answer (diagnostics and tests).
    pub fn pending_count(&self) -> usize {
        self.inner.state.lock().unwrap().pending.len()
    }

    /// Number of live event subscriptions (diagnostics and tests).
    pub fn subscriber_count(&self) -> usize {
        let mut st = self.inner.state.lock().unwrap();
        st.subscribers.retain(|s| !s.tx.is_closed());
        st.subscribers.len()
    }

    fn closed_text(&self) -> String {
        self.close_reason()
            .unwrap_or_else(|| "connection closed".to_string())
    }
}

/// Decode a base64 field of a CDP result (`Page.captureScreenshot.data`,
/// `Page.printToPDF.data`, `Network.getResponseBody.body` when
/// `base64Encoded`, screencast frames).
pub fn decode_base64_field(result: &Value, field: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let text = result
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("CDP result has no string field {field:?}"))?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|e| format!("CDP field {field:?} is not base64: {e}"))
}

/// The deepest JSON nesting accepted from the browser (the dom package addition).
/// serde_json's default limit (128) drops the `DOM.getDocument` reply of any
/// document more than ~60 elements deep, so the DOM build timed out on such
/// pages; Python's `json` (browser-use's CDP client) recurses to about
/// 1000 levels. The pre-scan keeps the unbounded parser off the stack-overflow
/// path for anything deeper.
const MAX_FRAME_DEPTH: usize = 1000;

/// Frames nested at most this deep parse on the caller's stack.
const SHALLOW_FRAME_DEPTH: usize = 128;
/// Stack for parsing a frame nested deeper than that. serde_json recurses
/// once per level, and a debug build needs a few KB a level (more for
/// objects): a 900-deep object overflowed a 2 MiB thread, which is what
/// every test thread and every tokio worker (the read loop) has, and a stack
/// overflow aborts the process. Only address space is reserved, and only
/// while such a frame is parsed.
const DEEP_FRAME_STACK: usize = 64 << 20;

/// The deepest `[`/`{` nesting in `frame` (strings skipped), counting no
/// further than `max + 1`.
fn max_nesting(frame: &[u8], max: usize) -> usize {
    let (mut depth, mut deepest, mut in_str, mut esc) = (0usize, 0usize, false, false);
    for &b in frame {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' | b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
                if depth > max {
                    return depth;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// Pages hold halves of characters: an emoji cut in two by their scripts, or
/// by one of ours. Chrome sends such a half as it is (`\ud83d`), which no
/// JSON text may hold, and the whole answer would be lost. Each becomes the
/// sign for an unknown character. `None`: there are none.
fn halves_mended(frame: &[u8]) -> Option<Vec<u8>> {
    let unit = |at: usize| -> Option<u16> {
        let hex = frame.get(at..at + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
    };
    let (mut out, mut at, mut mended) = (Vec::with_capacity(frame.len()), 0, false);
    while at < frame.len() {
        let len = match (frame[at], unit(at)) {
            (b'\\', Some(0xd800..=0xdbff)) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => 12,
            (b'\\', Some(0xd800..=0xdfff)) => {
                out.extend_from_slice(b"\\ufffd");
                mended = true;
                at += 6;
                continue;
            }
            // Also one that only makes the next sign a plain one.
            (b'\\', _) => 2,
            _ => 1,
        };
        let end = (at + len).min(frame.len());
        out.extend_from_slice(&frame[at..end]);
        at = end;
    }
    mended.then_some(out)
}

fn parse_unbounded(frame: &[u8]) -> Result<Value, String> {
    match parse_as_it_is(frame) {
        Err(e) => halves_mended(frame).map_or(Err(e), |frame| parse_as_it_is(&frame)),
        ok => ok,
    }
}

fn parse_as_it_is(frame: &[u8]) -> Result<Value, String> {
    use serde::Deserialize as _;
    let mut de = serde_json::Deserializer::from_slice(frame);
    de.disable_recursion_limit();
    let v = Value::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(v)
}

/// Parse one CDP frame (see [`MAX_FRAME_DEPTH`]). A deeply nested one is
/// parsed on a thread with a stack sized for it, so the result does not
/// depend on how much of the caller's stack is left.
fn parse_frame(frame: &[u8]) -> Result<Value, String> {
    let depth = max_nesting(frame, MAX_FRAME_DEPTH);
    if depth > MAX_FRAME_DEPTH {
        return Err(format!("JSON nested deeper than {MAX_FRAME_DEPTH} levels"));
    }
    if depth <= SHALLOW_FRAME_DEPTH {
        return parse_unbounded(frame);
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("cdp-deep-frame".into())
            .stack_size(DEEP_FRAME_STACK)
            .spawn_scoped(scope, || parse_unbounded(frame))
            .map_err(|e| format!("no thread to parse a deeply nested frame: {e}"))?
            .join()
            .map_err(|_| "parsing a deeply nested frame panicked".to_string())?
    })
}

async fn read_loop<R: AsyncRead + Unpin>(mut reader: R, inner: Weak<Inner>) {
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut chunk = vec![0u8; 64 * 1024];
    let reason = loop {
        let n = match reader.read(&mut chunk).await {
            Ok(0) => break "the browser closed the CDP pipe".to_string(),
            Ok(n) => n,
            Err(e) => break format!("reading from the browser failed: {e}"),
        };
        let Some(inner) = inner.upgrade() else {
            return;
        };
        let mut start = 0;
        let fresh = buf.len();
        buf.extend_from_slice(&chunk[..n]);
        // Only scan the bytes just added for terminators.
        let mut scan = fresh;
        while let Some(pos) = buf[scan..].iter().position(|&b| b == 0) {
            let end = scan + pos;
            let frame = &buf[start..end];
            if !frame.is_empty() {
                match parse_frame(frame) {
                    Ok(message) => inner.dispatch(message),
                    Err(e) => log::warn!("browser: unparseable CDP frame: {e}"),
                }
            }
            start = end + 1;
            scan = start;
        }
        if start > 0 {
            buf.drain(..start);
        }
    };
    if let Some(inner) = inner.upgrade() {
        inner.shut(&reason);
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(
    mut writer: W,
    mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
    inner: Weak<Inner>,
) {
    while let Some(bytes) = rx.recv().await {
        let res = async {
            writer.write_all(&bytes).await?;
            writer.flush().await
        }
        .await;
        if let Err(e) = res {
            if let Some(inner) = inner.upgrade() {
                inner.shut(&format!("writing to the browser failed: {e}"));
            }
            return;
        }
    }
}

/// A filtered stream of events. Ends (`recv` returns `None`) when the
/// connection closes. Dropping it unsubscribes.
pub struct EventStream {
    rx: mpsc::UnboundedReceiver<Event>,
    id: u64,
    inner: Weak<Inner>,
}

impl EventStream {
    /// The next matching event, or `None` once the connection has closed.
    pub async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }

    /// An already-queued event, without waiting.
    pub fn try_recv(&mut self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    /// Wait up to `timeout` for the next event satisfying `pred`, skipping
    /// the rest. `Ok(None)` on timeout; `Err` when the connection closed.
    pub async fn wait_for(
        &mut self,
        timeout: Duration,
        mut pred: impl FnMut(&Event) -> bool,
    ) -> Result<Option<Event>, CdpError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Err(_) => return Ok(None),
                Ok(None) => {
                    let reason = self
                        .inner
                        .upgrade()
                        .and_then(|i| {
                            let r = i.state.lock().unwrap().closed.clone();
                            r.map(|r| i.closed_message(&r))
                        })
                        .unwrap_or_else(|| "connection closed".to_string());
                    return Err(CdpError::Closed(reason));
                }
                Ok(Some(ev)) if pred(&ev) => return Ok(Some(ev)),
                Ok(Some(_)) => {}
            }
        }
    }
}

impl Stream for EventStream {
    type Item = Event;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        self.rx.poll_recv(cx)
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            if let Ok(mut st) = inner.state.lock() {
                st.subscribers.retain(|s| s.id != self.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{duplex, AsyncBufReadExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

    #[test]
    fn deep_frames_parse_within_the_bound() {
        let deep = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(serde_json::from_str::<Value>(&deep(200)).is_err(), "serde's default limit");
        assert!(parse_frame(deep(900).as_bytes()).is_ok());
        assert!(parse_frame(deep(1001).as_bytes()).is_err());
        // Brackets inside strings do not count.
        let s = format!("{{\"a\": \"{}\\\"\"}}", "[".repeat(5000));
        assert!(parse_frame(s.as_bytes()).is_ok());
        assert!(parse_frame(b"{} x").is_err());
    }

    #[test]
    fn half_a_character_does_not_lose_the_answer() {
        let value = |frame: &str| parse_frame(frame.as_bytes()).unwrap()["v"].as_str().unwrap().to_string();
        assert_eq!(value(r#"{"v":"ab\ud83d"}"#), "ab\u{fffd}");
        assert_eq!(value(r#"{"v":"\ude00\ud83d\ud83d\ude00\n"}"#), "\u{fffd}\u{fffd}\u{1f600}\n");
        assert_eq!(value(r#"{"v":"\\ud83d \ud83d"}"#), "\\ud83d \u{fffd}");
        assert!(parse_frame(br#"{"v":"\ud83d"#).is_err() && parse_frame(br#"{"v":"\u"}"#).is_err());
    }

    #[test]
    fn deep_frames_parse_whatever_stack_the_caller_has() {
        // A 2 MiB thread, like a tokio worker running the read loop; the
        // object form needs the most stack per level.
        let deep_object = format!("{}1{}", "{\"a\":".repeat(MAX_FRAME_DEPTH), "}".repeat(MAX_FRAME_DEPTH));
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || drop(parse_frame(deep_object.as_bytes()).unwrap()))
            .unwrap()
            .join()
            .unwrap();
    }

    /// A scripted fake browser on the other end of in-memory pipes.
    struct Fake {
        rx: BufReader<ReadHalf<DuplexStream>>,
        tx: WriteHalf<DuplexStream>,
    }

    impl Fake {
        async fn next_command(&mut self) -> Option<Value> {
            let mut buf = Vec::new();
            let n = self.rx.read_until(0, &mut buf).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.pop();
            serde_json::from_slice(&buf).ok()
        }
        async fn write(&mut self, v: Value) {
            let mut b = serde_json::to_vec(&v).unwrap();
            b.push(0);
            self.tx.write_all(&b).await.unwrap();
        }
    }

    fn pair() -> (CdpClient, Fake) {
        let (client_side, fake_side) = duplex(1 << 20);
        let (cr, cw) = tokio::io::split(client_side);
        let (fr, fw) = tokio::io::split(fake_side);
        let client = CdpClient::connect_with_timeout(cr, cw, Duration::from_secs(5));
        (
            client,
            Fake {
                rx: BufReader::new(fr),
                tx: fw,
            },
        )
    }

    #[tokio::test]
    async fn command_round_trip_and_protocol_error() {
        let (client, mut fake) = pair();
        let server = tokio::spawn(async move {
            let c = fake.next_command().await.unwrap();
            assert_eq!(c["method"], "Browser.getVersion");
            assert!(c.get("sessionId").is_none());
            fake.write(json!({"id": c["id"], "result": {"product": "Fake/1"}}))
                .await;
            let c = fake.next_command().await.unwrap();
            assert_eq!(c["sessionId"], "S1");
            fake.write(json!({"id": c["id"], "error": {"code": -32000, "message": "nope"}}))
                .await;
            fake
        });
        let v = client.send("Browser.getVersion", Value::Null, None).await.unwrap();
        assert_eq!(v["product"], "Fake/1");
        let err = client.send("DOM.foo", json!({}), Some("S1")).await.unwrap_err();
        match err {
            CdpError::Protocol { code, message, .. } => {
                assert_eq!(code, -32000);
                assert_eq!(message, "nope");
            }
            other => panic!("{other:?}"),
        }
        server.await.unwrap();
        assert_eq!(client.pending_count(), 0);
    }

    #[tokio::test]
    async fn timeout_does_not_wedge_later_commands() {
        let (client, mut fake) = pair();
        let server = tokio::spawn(async move {
            let slow = fake.next_command().await.unwrap();
            let fast = fake.next_command().await.unwrap();
            // Answer the second, then (late) the first.
            fake.write(json!({"id": fast["id"], "result": {"ok": 2}})).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            fake.write(json!({"id": slow["id"], "result": {"ok": 1}})).await;
            let third = fake.next_command().await.unwrap();
            fake.write(json!({"id": third["id"], "result": {"ok": 3}})).await;
        });
        let slow = client.send_timeout("Slow.x", json!({}), None, Duration::from_millis(50));
        let fast = client.send("Fast.x", json!({}), None);
        let (slow, fast) = tokio::join!(slow, fast);
        assert!(slow.unwrap_err().is_timeout());
        assert_eq!(fast.unwrap()["ok"], 2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(client.pending_count(), 0);
        assert_eq!(client.send("Third.x", json!({}), None).await.unwrap()["ok"], 3);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn handler_sending_commands_cannot_deadlock_and_idle_subscriber_does_not_block() {
        let (client, mut fake) = pair();
        // A subscriber that never reads.
        let _idle = client.subscribe(EventFilter::any());
        let mut dialogs = client.subscribe(EventFilter::method("Page.*").session("S1"));
        let server = tokio::spawn(async move {
            for i in 0..1000 {
                fake.write(json!({"method": "Network.dataReceived", "params": {"i": i}}))
                    .await;
            }
            fake.write(json!({"method": "Page.javascriptDialogOpening", "sessionId": "S2", "params": {}}))
                .await;
            fake.write(json!({"method": "Page.javascriptDialogOpening", "sessionId": "S1", "params": {"message": "hi"}}))
                .await;
            let c = fake.next_command().await.unwrap();
            assert_eq!(c["method"], "Page.handleJavaScriptDialog");
            fake.write(json!({"id": c["id"], "result": {}})).await;
            fake
        });
        // The handler: on an event, send a command and await its answer.
        let ev = dialogs.recv().await.unwrap();
        assert_eq!(ev.session_id.as_deref(), Some("S1"));
        assert_eq!(ev.params["message"], "hi");
        client
            .send("Page.handleJavaScriptDialog", json!({"accept": true}), Some("S1"))
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn eof_fails_pending_ends_streams_and_rejects_later_sends() {
        let (client, mut fake) = pair();
        let mut stream = client.subscribe(EventFilter::any());
        let server = tokio::spawn(async move {
            let _c = fake.next_command().await.unwrap();
            drop(fake); // the browser dies with the command outstanding
        });
        let err = client.send("Page.navigate", json!({}), None).await.unwrap_err();
        assert!(err.is_closed(), "{err:?}");
        assert!(stream.recv().await.is_none());
        server.await.unwrap();
        client.closed().await;
        assert!(client.is_closed());
        let err = client.send("Page.navigate", json!({}), None).await.unwrap_err();
        assert!(err.is_closed());
        assert!(client.subscribe(EventFilter::any()).recv().await.is_none());
    }

    #[tokio::test]
    async fn a_tab_that_closes_leaves_nobody_waiting() {
        let (client, mut fake) = pair();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                fake.next_command().await.unwrap();
            }
            fake.write(json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S1"}})).await;
            fake
        });
        let press = client.send("Input.dispatchMouseEvent", json!({}), Some("S1"));
        let asked = client.send("Runtime.evaluate", json!({}), Some("S1"));
        let other = client.send_timeout("Runtime.evaluate", json!({}), Some("S2"), Duration::from_millis(300));
        let (press, asked, other) = tokio::join!(press, asked, other);
        assert_eq!(press.unwrap(), json!({}));
        assert!(matches!(asked.unwrap_err(), CdpError::Protocol { message, .. } if message.contains("not found")));
        assert!(other.unwrap_err().is_timeout());
        server.await.unwrap();
        assert_eq!(client.pending_count(), 0);
    }

    #[tokio::test]
    async fn dropped_stream_unsubscribes_and_dropped_send_forgets_pending() {
        let (client, _fake) = pair();
        let s = client.subscribe(EventFilter::any());
        assert_eq!(client.subscriber_count(), 1);
        drop(s);
        assert_eq!(client.subscriber_count(), 0);
        let fut = client.send("Never.answered", json!({}), None);
        let _ = tokio::time::timeout(Duration::from_millis(20), fut).await;
        assert_eq!(client.pending_count(), 0);
    }

    #[test]
    fn base64_fields() {
        assert_eq!(decode_base64_field(&json!({"data": "aGk="}), "data").unwrap(), b"hi");
        assert!(decode_base64_field(&json!({"data": "!!"}), "data").is_err());
        assert!(decode_base64_field(&json!({}), "data").is_err());
    }

    #[test]
    fn filter_matching() {
        let ev = |m: &str, s: Option<&str>| Event {
            method: m.into(),
            params: Value::Null,
            session_id: s.map(Into::into),
        };
        assert!(EventFilter::any().matches(&ev("A.b", None)));
        assert!(EventFilter::method("Target.*").matches(&ev("Target.attachedToTarget", Some("x"))));
        assert!(!EventFilter::method("Target.*").matches(&ev("Page.x", None)));
        assert!(!EventFilter::method("Page.x").browser_level().matches(&ev("Page.x", Some("s"))));
        assert!(EventFilter::methods(["A.a", "B.b"]).session("s").matches(&ev("B.b", Some("s"))));
        assert!(!EventFilter::methods(["A.a"]).session("s").matches(&ev("A.a", Some("t"))));
    }
}
