//! Whether the server can be reached, as the calls to it find out.
//!
//! Every call of a session goes through one client, and whichever meets a
//! server that is not there says so here. Work that only prepares the next
//! step is dropped then ([`Reach::while_open`]) instead of trying on in
//! silence: the call that matters is the one that waits for the server and
//! shows it.

use super::RetryStatus;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How long the first connection of a request may take before it counts as
/// not coming about, and the most one is given: every one that failed gives
/// the next more time, so the person hears of a machine that does not answer
/// within seconds and a slow line still gets through.
const FIRST: Duration = Duration::from_secs(3);
const MOST: Duration = Duration::from_secs(20);
/// A server found shut this short a time ago still is.
const FRESH: Duration = Duration::from_secs(2);
/// Servers hold an idle connection at least this long, most much longer.
const HELD: Duration = Duration::from_secs(20);

impl super::ProviderClient {
    /// Have a connection to the server ready for a request that is about to
    /// come (a session was opened, the person begins to type or to speak):
    /// finding and greeting a server far away takes longer than all Meccha
    /// does before a request. Costs nothing while one is open, and nothing is
    /// asked of the model.
    pub fn come_near(&self) {
        if !self.reach.is_near() && !crate::swarm::is_local_endpoint(&self.config.base_url) {
            tokio::spawn(self.connect());
        }
    }

    fn connect(&self) -> impl Future<Output = ()> + Send + 'static {
        let request = self.client.head(super::probe::server_root(&self.config.base_url)).timeout(MOST).send();
        let reach = self.reach.clone();
        async move {
            // Whatever it says to that, it is there.
            if let Ok(answer) = request.await {
                let _ = answer.bytes().await;
                *reach.heard.lock().unwrap() = Some(Instant::now());
            }
        }
    }
}

/// What went wrong with a call.
#[derive(Clone, Debug)]
pub struct Trouble {
    pub retry: RetryStatus,
    pub model: String,
    /// Nothing sent now is answered: no connection, or the key or the model
    /// is refused.
    pub shut: bool,
    at: Instant,
}

pub struct Reach {
    now: watch::Sender<Option<Trouble>>,
    slow: AtomicU32,
    /// Requests that have gone out whole.
    out: watch::Sender<usize>,
    /// When the server last answered.
    heard: std::sync::Mutex<Option<Instant>>,
    line: watch::Sender<Line>,
    /// How many readings ahead are under way.
    ahead: watch::Sender<usize>,
    /// For tests: a server that does one thing at a time.
    pub in_line: std::sync::atomic::AtomicBool,
}

/// What the server is at.
#[derive(Default)]
struct Line {
    /// Calls of the person's own work that are out, and others.
    work: usize,
    others: usize,
    /// What it read last begins like the next request of the work, so that it
    /// need not read that again.
    fresh: bool,
}

/// A call, for as long as it is out.
pub struct Out {
    reach: Arc<Reach>,
    work: bool,
}

impl Drop for Out {
    fn drop(&mut self) {
        self.reach.line.send_modify(|line| *(if self.work { &mut line.work } else { &mut line.others }) -= 1);
    }
}

/// How often a server is looked at while others use it, and how long it has to
/// be left alone before they count as gone: a program at work asks again and
/// again, with short pauses.
const GLANCE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 500 });
const LEFT: Duration = Duration::from_millis(if cfg!(test) { 60 } else { 5_000 });

/// What a server says of itself when it is asked.
enum Said {
    This(String),
    /// Nothing in time: it is busy.
    Late,
    Unknown,
}

/// Work that only saves time later gives way to every other program that uses
/// the server. llama.cpp tells who is served (`/slots`) and, where it was
/// started with `--metrics`, who waits; most others tell nothing.
impl super::ProviderClient {
    async fn tells(&self, path: &str) -> Said {
        let Ok(headers) = self.headers() else { return Said::Unknown };
        let url = format!("{}{path}", super::probe::server_root(&self.config.base_url));
        match self.client.get(url).headers(headers).timeout(FIRST).send().await {
            Ok(said) if said.status().is_success() => said.text().await.map_or(Said::Unknown, Said::This),
            Err(late) if late.is_timeout() && !late.is_connect() => Said::Late,
            _ => Said::Unknown,
        }
    }

    /// Whether anybody is served there; `None` where that is not known.
    async fn is_serving(&self) -> Option<bool> {
        match self.tells("/slots").await {
            Said::Late => Some(true),
            Said::Unknown => None,
            Said::This(said) => {
                let slots: Vec<serde_json::Value> = serde_json::from_str(&said).ok()?;
                slots.iter().map(|slot| slot["is_processing"].as_bool()).try_fold(false, |any, one| Some(any || one?))
            }
        }
    }

    /// Whether anybody has to wait there; `None` where that is not known.
    async fn keeps_waiting(&self) -> Option<bool> {
        match self.tells("/metrics").await {
            Said::Late => Some(false),
            Said::Unknown => None,
            Said::This(said) => {
                let waiting = said.lines().find_map(|line| line.strip_prefix("llamacpp:requests_deferred "))?;
                Some(waiting.trim().parse::<f64>().ok()? > 0.0)
            }
        }
    }

    /// Whether it would be seen that another program needs the server.
    pub async fn tells_of_others(&self) -> bool {
        self.is_serving().await.is_some() && self.keeps_waiting().await.is_some()
    }

    /// Until no other program is served there, as far as that is known.
    pub async fn left_alone(&self) {
        let mut since: Option<Instant> = None;
        let mut met = false;
        while let Some(busy) = self.is_serving().await {
            if busy {
                (since, met) = (None, true);
            } else if !met || since.get_or_insert_with(Instant::now).elapsed() >= LEFT {
                return;
            }
            tokio::time::sleep(GLANCE).await;
        }
    }

    /// Until somebody has to wait there; never where that is not known.
    pub async fn others_wait(&self) {
        while let Some(waiting) = self.keeps_waiting().await {
            if waiting {
                return;
            }
            tokio::time::sleep(GLANCE).await;
        }
        std::future::pending().await
    }
}

impl super::ProviderClient {
    /// Whether a question of Meccha's own beside the person's work costs that
    /// work nothing. A service does many things at once. On one graphics card
    /// nothing is beside, everything is in line, also where the server takes
    /// several calls: there the work goes first, unless two answers at once
    /// were measured to come about as fast as one.
    pub fn at_once(&self, model: &str) -> bool {
        if cfg!(test) {
            return !self.reach.in_line.load(Ordering::SeqCst);
        }
        self.takes_many(model)
    }

    fn takes_many(&self, model: &str) -> bool {
        let one = self.models.probe_report().and_then(|p| p.props.as_ref()?.total_slots) == Some(1);
        !one && (!crate::swarm::is_local_endpoint(&self.config.base_url) || crate::swarm::free_beside(&self.config, model))
    }
}

impl Default for Reach {
    fn default() -> Self {
        Self { now: watch::channel(None).0, slow: AtomicU32::new(0), out: watch::channel(0).0, heard: Default::default(), line: watch::channel(Line::default()).0, ahead: watch::channel(0).0, in_line: Default::default() }
    }
}

/// See [`Reach::reads_ahead`].
pub struct Ahead(Arc<Reach>);

impl Drop for Ahead {
    fn drop(&mut self) {
        self.0.ahead.send_modify(|n| *n -= 1);
    }
}

/// See [`Reach::going_out`].
pub struct GoingOut {
    seen: watch::Receiver<usize>,
    from: usize,
}

impl GoingOut {
    /// Until `count` have.
    pub async fn gone(mut self, count: usize) {
        let from = self.from;
        let _ = self.seen.wait_for(|n| *n >= from + count).await;
    }
}

impl Reach {
    pub fn note(&self, model: &str, retry: RetryStatus, shut: bool) {
        self.now.send_replace(Some(Trouble { retry, model: model.to_string(), shut, at: Instant::now() }));
    }

    /// For somebody whose request is to come after others: counts those that
    /// go out from now on.
    pub fn going_out(&self) -> GoingOut {
        let seen = self.out.subscribe();
        let from = *seen.borrow();
        GoingOut { seen, from }
    }

    /// Whether anybody waits for a request to go out.
    pub fn awaited(&self) -> bool {
        self.out.receiver_count() > 0
    }

    pub fn went_out(&self) {
        self.out.send_modify(|n| *n += 1);
    }

    /// The start of the next request is being read ahead, until this is dropped.
    pub fn reads_ahead(self: &Arc<Self>) -> Ahead {
        self.ahead.send_modify(|n| *n += 1);
        Ahead(self.clone())
    }

    /// Until nothing is read ahead any more. The work's own request begins
    /// with just that: a server that is let finish goes on from there, and
    /// one that is stopped may forget it all.
    pub async fn read_out(&self) {
        let _ = self.ahead.subscribe().wait_for(|n| *n == 0).await;
    }

    /// A call goes out.
    pub fn takes(self: &Arc<Self>, lane: crate::models::Lane) -> Out {
        use crate::models::Lane;
        let work = lane == Lane::Main;
        self.line.send_modify(|line| {
            *(if work { &mut line.work } else { &mut line.others }) += 1;
            line.fresh = matches!(lane, Lane::Main | Lane::SideShared);
        });
        Out { reach: self.clone(), work }
    }

    /// Until no call of the person's own work is out.
    pub async fn free(&self) {
        let _ = self.line.subscribe().wait_for(|line| line.work == 0).await;
    }

    /// Until that work needs the model.
    pub async fn needed(&self) {
        let _ = self.line.subscribe().wait_for(|line| line.work > 0).await;
    }

    /// Until the server is at nothing and has last read something else than
    /// what the work begins with.
    pub async fn cold(&self) {
        let _ = self.line.subscribe().wait_for(|line| line.work + line.others == 0 && !line.fresh).await;
    }

    /// The server was asked something outside of a request and is not there.
    pub fn unreachable(&self, model: &str, error: &super::ProviderError) {
        let retry = RetryStatus { attempt: 1, max_retries: None, delay: Duration::ZERO, reason: error.short_reason(), error: error.to_string(), status: None, discarded_partial: false };
        self.note(model, retry, true);
    }

    /// A new request goes out: its first connection is not given long.
    pub fn begin(&self) {
        self.slow.store(0, Ordering::SeqCst);
    }

    /// A call was answered.
    pub fn clear(&self) {
        *self.heard.lock().unwrap() = Some(Instant::now());
        self.now.send_if_modified(|now| now.take().is_some());
    }

    /// Whether the connection the last answer came on is surely open yet.
    fn is_near(&self) -> bool {
        self.heard.lock().unwrap().is_some_and(|at| at.elapsed() < HELD)
    }

    /// What keeps calls of `model` from being answered, if that was found
    /// out just now.
    pub fn shut(&self, model: &str) -> Option<Trouble> {
        self.now.borrow().clone().filter(|t| t.keeps_out(model) && t.at.elapsed() < FRESH)
    }

    /// `work` is worth nothing without the server: the trouble, as soon as any
    /// call finds it shut. `tell` hears of every trouble meanwhile.
    pub async fn while_open<T>(&self, model: &str, work: impl Future<Output = T>, tell: impl Fn(&Trouble)) -> Result<T, Trouble> {
        if let Some(trouble) = self.shut(model) {
            tell(&trouble);
            return Err(trouble);
        }
        self.heard(work, |trouble| {
            tell(trouble);
            trouble.keeps_out(model)
        })
        .await
    }

    /// `work` tries for as long as it does: `tell` hears what it meets.
    pub async fn telling<T>(&self, work: impl Future<Output = T>, tell: impl Fn(&Trouble)) -> T {
        let done = self.heard(work, |trouble| {
            tell(trouble);
            false
        });
        match done.await {
            Ok(done) => done,
            Err(_) => unreachable!("nothing stops it"),
        }
    }

    async fn heard<T>(&self, work: impl Future<Output = T>, over: impl Fn(&Trouble) -> bool) -> Result<T, Trouble> {
        let mut news = self.now.subscribe();
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                Ok(()) = news.changed() => {
                    let trouble = news.borrow_and_update().clone();
                    if let Some(trouble) = trouble.filter(|t| over(t)) {
                        return Err(trouble);
                    }
                }
                done = &mut work => return Ok(done),
            }
        }
    }

    fn patience(&self) -> Duration {
        FIRST.saturating_mul(1 << self.slow.load(Ordering::SeqCst).min(8)).min(MOST)
    }
}

impl Trouble {
    /// A model that is not there says nothing about the others.
    fn keeps_out(&self, model: &str) -> bool {
        self.shut && (self.retry.status.is_none() || self.model == model)
    }
}

/// For a client whose server may work for minutes before it answers or even
/// reads: silence is its right, but its machine answers when asked whether
/// the connection stands. One that stays away for three minutes is gone.
pub fn lasting(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    // Else the client gives up on a server that is there and has not read
    // for 30 s, and on every line that is away for a moment longer.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let client = client.tcp_user_timeout(None);
    client.tcp_keepalive(Duration::from_secs(60)).tcp_keepalive_interval(Duration::from_secs(30)).tcp_keepalive_retries(4)
}

/// Put around the client's connector: see [`FIRST`].
#[derive(Clone)]
pub struct Patience(pub Arc<Reach>);

#[derive(Clone)]
pub struct Patient<S> {
    inner: S,
    reach: Arc<Reach>,
}

impl<S> tower::Layer<S> for Patience {
    type Service = Patient<S>;
    fn layer(&self, inner: S) -> Patient<S> {
        Patient { inner, reach: self.0.clone() }
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

impl<S, R> tower::Service<R> for Patient<S>
where
    S: tower::Service<R, Error = BoxError>,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, to: R) -> Self::Future {
        let (reach, connecting) = (self.reach.clone(), self.inner.call(to));
        Box::pin(async move {
            let patience = reach.patience();
            match tokio::time::timeout(patience, connecting).await {
                Ok(done) => {
                    if done.is_ok() {
                        reach.slow.store(0, Ordering::SeqCst);
                    }
                    done
                }
                Err(_) => {
                    reach.slow.fetch_add(1, Ordering::SeqCst);
                    Err(format!("no connection within {}s", patience.as_secs()).into())
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trouble(status: Option<u16>) -> RetryStatus {
        RetryStatus { attempt: 1, max_retries: None, delay: Duration::ZERO, reason: "Can't reach h".into(), error: String::new(), status, discarded_partial: false }
    }

    #[tokio::test]
    async fn preparation_stops_as_soon_as_any_call_finds_the_server_shut() {
        let reach = Arc::new(Reach::default());
        let forever = || std::future::pending::<()>();
        let other = reach.clone();
        tokio::spawn(async move {
            // Busy is not shut, and another model that is refused says
            // nothing about this one.
            other.note("small", trouble(Some(529)), false);
            tokio::time::sleep(Duration::from_millis(20)).await;
            other.note("small", trouble(Some(404)), true);
            tokio::time::sleep(Duration::from_millis(20)).await;
            other.note("small", trouble(None), true);
        });
        let told = std::sync::Mutex::new(Vec::new());
        let ended = tokio::time::timeout(Duration::from_secs(5), reach.while_open("big", forever(), |t| told.lock().unwrap().push(t.retry.status))).await.unwrap();
        assert_eq!(ended.unwrap_err().retry.status, None);
        assert_eq!(*told.lock().unwrap(), [Some(529), Some(404), None], "each is heard of");
        // Known already: not even begun. Answered since: goes on.
        assert!(reach.while_open("big", async { 1 }, |_| {}).await.is_err());
        reach.clear();
        assert_eq!(reach.while_open("big", async { 1 }, |_| {}).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn the_request_after_coming_near_needs_no_new_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let met = Arc::new(AtomicU32::new(0));
        let count = met.clone();
        tokio::spawn(async move {
            while let Ok((mut line, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let (mut asked, mut some) = (Vec::new(), [0; 1024]);
                    while let Ok(n @ 1..) = line.read(&mut some).await {
                        asked.extend_from_slice(&some[..n]);
                        if asked.ends_with(b"\r\n\r\n") {
                            asked.clear();
                            let _ = line.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n").await;
                        }
                    }
                });
            }
        });
        let config = crate::config::ProviderConfig { base_url: format!("{url}/v1"), ..Default::default() };
        let provider = super::super::ProviderClient::new(config).unwrap();
        assert!(!provider.reach.is_near());
        provider.connect().await;
        assert!(provider.reach.is_near());
        // The connection goes back a moment after its answer was read.
        tokio::time::sleep(Duration::from_millis(200)).await;
        provider.client.get(&url).send().await.unwrap();
        assert_eq!(met.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_work_goes_first_and_the_server_is_cold_after_anything_else() {
        use crate::models::Lane;
        use futures_util::FutureExt as _;
        let reach = Arc::new(Reach::default());
        // Nothing has been read yet.
        assert!(reach.cold().now_or_never().is_some());
        let work = reach.takes(Lane::Main);
        assert!(reach.needed().now_or_never().is_some() && reach.free().now_or_never().is_none());
        drop(work);
        assert!(reach.free().now_or_never().is_some() && reach.needed().now_or_never().is_none());
        assert!(reach.cold().now_or_never().is_none(), "it has just read the start of the next request");
        let other = reach.takes(Lane::Agent);
        assert!(reach.cold().now_or_never().is_none(), "it is at work");
        drop(other);
        assert!(reach.cold().now_or_never().is_some());
        drop(reach.takes(Lane::SideShared));
        assert!(reach.cold().now_or_never().is_none());
        let ahead = reach.reads_ahead();
        assert!(reach.read_out().now_or_never().is_none());
        drop(ahead);
        assert!(reach.read_out().now_or_never().is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_only_saves_time_later_gives_way_to_other_programs_at_the_server() {
        use crate::mock_server::{MockServer, Reply};
        use serde_json::json;
        let server = MockServer::start(vec![Reply::Text("unused".into())]).await;
        let config = crate::config::ProviderConfig { base_url: format!("{}/v1", server.url), auth: Some("none".into()), ..Default::default() };
        let provider = super::super::ProviderClient::new(config).unwrap();
        let soon = Duration::from_millis(400);
        let tells = |path: &str, said: String| { server.routes.lock().unwrap().insert(path.into(), (200, said)); };
        // One that does not tell is not waited for, nor given up for others.
        tells("/slots", "{}".into());
        tells("/metrics", "# other".into());
        tokio::time::timeout(soon, provider.left_alone()).await.unwrap();
        assert!(tokio::time::timeout(soon, provider.others_wait()).await.is_err());
        assert!(!provider.tells_of_others().await);
        // Nobody is there: at once.
        server.route("/slots", json!([{"is_processing": false}]));
        tokio::time::timeout(soon, provider.left_alone()).await.unwrap();
        // Somebody is, and pauses between two questions.
        server.route("/slots", json!([{"is_processing": false}, {"is_processing": true}]));
        assert!(tokio::time::timeout(soon, provider.left_alone()).await.is_err());
        let free = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            server.route("/slots", json!([{"is_processing": false}, {"is_processing": false}]));
            Instant::now()
        };
        let (freed, over) = tokio::join!(free, async { provider.left_alone().await; Instant::now() });
        assert!(over.duration_since(freed) >= LEFT, "{:?}", over.duration_since(freed));
        assert!(!provider.tells_of_others().await, "who waits is not known");
        tells("/metrics", "# HELP x\nllamacpp:requests_deferred 0\n".into());
        assert!(provider.tells_of_others().await);
        assert!(tokio::time::timeout(soon, provider.others_wait()).await.is_err());
        tells("/metrics", "# HELP x\nllamacpp:requests_deferred 1\n".into());
        tokio::time::timeout(soon, provider.others_wait()).await.unwrap();
    }

    /// A front of its own before a model on the person's machine: it knows the
    /// models and little else, and answers `/metrics` with nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_of_ones_own_that_tells_nothing_does_one_thing_at_a_time_and_may_have_others() {
        use crate::mock_server::{MockServer, Reply};
        let server = MockServer::start(vec![Reply::Text("unused".into())]).await;
        for (path, status, said) in [
            ("/v1/models", 200, r#"{"data": [{"id": "m", "owned_by": "arcane"}]}"#),
            ("/health", 200, r#"{"status": "ok", "sessions": 2, "context": 524288}"#),
            ("/metrics", 200, ""),
            ("/props", 404, ""),
            ("/slots", 404, ""),
            ("/version", 404, ""),
        ] {
            server.routes.lock().unwrap().insert(path.into(), (status, said.into()));
        }
        let config = crate::config::ProviderConfig { base_url: server.url.clone(), auth: Some("none".into()), model: "m".into(), ..Default::default() };
        let provider = super::super::ProviderClient::new(config).unwrap();
        provider.start_session("m", false).await;
        assert!(!provider.takes_many("m"));
        assert!(!provider.tells_of_others().await);
        let soon = Duration::from_millis(400);
        tokio::time::timeout(soon, provider.left_alone()).await.unwrap();
        assert!(tokio::time::timeout(soon, provider.others_wait()).await.is_err());
    }

    #[test]
    fn a_line_that_is_slow_gets_more_time_each_time() {
        let reach = Reach::default();
        let waits: Vec<u64> = (0..5).map(|n| { reach.slow.store(n, Ordering::SeqCst); reach.patience().as_secs() }).collect();
        assert_eq!(waits, [3, 6, 12, 20, 20]);
        reach.begin();
        assert_eq!(reach.patience(), FIRST);
    }
}
