//! The next request, on its way while the model still writes.
//!
//! Every request carries the whole conversation again, and on a slow line
//! that is most of a step: 4 MB took 18 s, measured, although all but the
//! last few thousand bytes were known half a minute earlier. So as soon as
//! an answer begins, what the request after it is sure to start with goes
//! out: everything up to the message being answered. The end follows when
//! the reply and the results of its calls are there. A server acts on a
//! request once it has all of it, so one that is never finished does nothing.
//!
//! After a short answer there was no time for that, though the line often lay
//! idle for long during the one before. So where a server has taken one such
//! request, the line's idle time goes into the two after it as well: they
//! begin the same way. They go at the line's pace and only while nothing
//! else does, for a relay takes any amount at once and would send all of it
//! side by side; as the talk grows, so do they. Only where the line is
//! measured to be what holds the work up, and only to a server on one's own
//! network: one that others share, or that is paid for, may count them.
//!
//! What was sent early is used only if the finished request begins with
//! exactly those bytes. Whatever goes wrong here costs nothing but the
//! upload: the request then goes out whole, as it always did.
//!
//! Several conversations share the line. While a request that is due goes
//! out, those that are not wait, but for a sign of life.

use bytes::Bytes;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const PIECE: usize = 32 * 1024;
/// An upload shorter than this is not worth starting early.
pub const WORTH: f64 = 0.25;
/// While the end is awaited a space goes out this often (JSON allows it
/// between two messages): a line that lies idle is cut off or slows down.
const SIGN_OF_LIFE: Duration = Duration::from_secs(4);
/// Room for those spaces.
const SPACES: usize = 1024;
/// How long the end is awaited, and how often a connection the server gave
/// up on is begun anew meanwhile.
const LONGEST: Duration = Duration::from_secs(600);
const TRIES: usize = 3;
/// A server that hangs up sooner does not take such a request.
const SOON: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
/// Another request that waits this long may be held up by one that is not
/// finished: some servers take one at a time.
pub const IN_THE_WAY: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 20 });
/// An answer this soon after making way says that it was.
const MADE_WAY: Duration = Duration::from_secs(3);
/// The start of an upload only fills the buffers on this side.
const BUFFERED: usize = 640 * 1024;
/// Ends looked at to guess how long the next one is.
const ENDS: usize = 24;
/// Requests in stock besides the next one. Played again with an hour of real
/// work: the first two take most of what is left to wait for, a third little.
const STOCK: usize = 2;
/// Seconds a request has to be on its way for that.
const STOCK_WORTH: f64 = 1.0;

/// What a conversation keeps from step to step. Every other field goes
/// behind the messages: how much is thought about a step, for one, depends on
/// what comes before it, which nobody knows while the model still writes.
const STEADY: [&str; 4] = ["model", "stream", "system", "tools"];

/// A request body laid out so that the next one of the same conversation
/// begins with the same bytes.
pub fn laid_out(body: &Value) -> serde_json::Result<Vec<u8>> {
    let (Some(fields), Some(messages)) = (body.as_object(), body["messages"].as_array()) else { return serde_json::to_vec(body) };
    let mut out = start(fields, messages)?;
    out.push(b']');
    for (name, value) in fields.iter().filter(|(name, _)| *name != "messages" && !STEADY.contains(&name.as_str())) {
        out.push(b',');
        serde_json::to_writer(&mut out, name)?;
        out.push(b':');
        serde_json::to_writer(&mut out, value)?;
    }
    out.push(b'}');
    Ok(out)
}

fn start(fields: &serde_json::Map<String, Value>, messages: &[Value]) -> serde_json::Result<Vec<u8>> {
    let mut out = vec![b'{'];
    for (name, value) in fields.iter().filter(|(name, _)| STEADY.contains(&name.as_str())) {
        serde_json::to_writer(&mut out, name)?;
        out.push(b':');
        serde_json::to_writer(&mut out, value)?;
        out.push(b',');
    }
    out.extend_from_slice(b"\"messages\":[");
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        serde_json::to_writer(&mut out, message)?;
    }
    Ok(out)
}

/// What the request after this one begins with: `next` is that request with
/// `open` messages at its end whose content is not known yet.
pub fn beginning(next: &Value, open: usize) -> Option<Vec<u8>> {
    let messages = next["messages"].as_array()?;
    start(next.as_object()?, messages.get(..messages.len().checked_sub(open)?)?).ok()
}

/// How long the last steps of a request are, but for its `open` messages at
/// the end: each answer with all that came up to the next one.
pub fn steps(body: &Value, open: usize) -> Vec<usize> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (mut out, mut long) = (Vec::new(), Count(0));
    for message in body["messages"].as_array().into_iter().flatten().rev().skip(open) {
        if out.len() == ENDS {
            break;
        }
        // The comma before it.
        long.0 += 1;
        let _ = serde_json::to_writer(&mut long, message);
        if message["role"] == "assistant" {
            out.push(std::mem::take(&mut long.0));
        }
    }
    out
}

/// The line to a server: how many requests that are due are going out, and
/// who waits for them.
#[derive(Default)]
struct Lane(Mutex<(usize, Vec<Waker>)>);

impl Lane {
    /// Whether something that is due goes out. `cx` is woken once it is not.
    fn taken(&self, cx: &Context<'_>) -> bool {
        let mut lane = self.0.lock().unwrap();
        if lane.0 > 0 && !lane.1.iter().any(|w| w.will_wake(cx.waker())) {
            lane.1.push(cx.waker().clone());
        }
        lane.0 > 0
    }

    fn wake(&self) {
        let waiting = std::mem::take(&mut self.0.lock().unwrap().1);
        waiting.into_iter().for_each(Waker::wake);
    }
}

/// A request that is due is going out, until this is dropped.
pub struct Due(Arc<Lane>);

impl Drop for Due {
    fn drop(&mut self) {
        let left = {
            let mut lane = self.0 .0.lock().unwrap();
            lane.0 -= 1;
            lane.0
        };
        if left == 0 {
            self.0.wake();
        }
    }
}

/// What is known of a server's ways with unfinished requests.
#[derive(Default)]
struct Ways {
    /// It wants to be told the length at the start.
    length: bool,
    /// How often another request was answered once this made way.
    in_the_way: u32,
    /// How long the ends were.
    ends: VecDeque<usize>,
    /// How often one was given up although the server was only slow.
    slow: u32,
    /// After how long one was given up, until the next answer says why.
    given_up: Option<Duration>,
    /// It answered one that had set out early.
    takes: bool,
    /// How often it gave one of the stock up since then.
    gave_up: u32,
    /// When the line there has carried all it was given.
    free: Option<Instant>,
}

impl Ways {
    fn carries(&mut self, bytes: usize, pace: f64) {
        let now = Instant::now();
        self.free = Some(self.free.map_or(now, |free| free.max(now)) + Duration::from_secs_f64(bytes as f64 / pace.max(1.0)));
    }
}

/// Unfinished requests to the servers in use, shared by every copy of a
/// client.
#[derive(Default)]
pub struct Aheads {
    held: Mutex<Vec<Held>>,
    ways: Mutex<HashMap<String, Ways>>,
    lanes: Mutex<HashMap<String, Arc<Lane>>>,
    /// What fills the stock of each conversation.
    keepers: Mutex<HashMap<u64, Task>>,
    /// Bytes that went for nothing.
    lost: Arc<AtomicUsize>,
    /// The pace the line is taken to have where nothing measures it.
    #[cfg(test)]
    pub pace: Mutex<Option<f64>>,
    #[cfg(test)]
    no_stock: std::sync::atomic::AtomicBool,
}

/// What an unfinished request may send by now.
struct Feed(Mutex<Fed>);

struct Fed {
    /// All that is known of it, up to the end of a message.
    known: Bytes,
    /// So much of that may go.
    may: usize,
    /// It is whole.
    whole: bool,
    /// The one that is due next, not one of the stock.
    next: bool,
    waker: Option<Waker>,
}

impl Feed {
    fn change<T>(&self, change: impl FnOnce(&mut Fed) -> T) -> T {
        let mut fed = self.0.lock().unwrap();
        let out = change(&mut fed);
        if let Some(waker) = fed.waker.take() {
            waker.wake();
        }
        out
    }
}

struct Held {
    /// The conversation it belongs to.
    talk: u64,
    url: String,
    feed: Arc<Feed>,
    /// The length the server was told; 0: none.
    total: Arc<AtomicUsize>,
    go: oneshot::Sender<Go>,
    gone: Arc<AtomicUsize>,
    moved: Moved,
    due: Arc<Mutex<Option<Due>>>,
    /// Ends the upload when it is dropped.
    task: Task,
}

/// When the last of a request went out.
type Moved = Arc<Mutex<Option<Instant>>>;

impl Held {
    /// It begins as `start` does, and there is room for what is new: it goes
    /// on to there. How many bytes that leaves to be sent.
    fn grow(&self, start: &Bytes, next: bool) -> Option<usize> {
        let total = self.total.load(Ordering::SeqCst);
        self.feed.change(|fed| {
            if !start.starts_with(&fed.known) || total > 0 && start.len() + SPACES > total {
                return None;
            }
            fed.known = start.clone();
            let left = fed.known.len() - fed.may;
            if next {
                fed.may = fed.known.len();
            }
            fed.next = next;
            Some(left)
        })
    }
}

struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Go {
    whole: Bytes,
    answer: oneshot::Sender<Option<reqwest::Result<reqwest::Response>>>,
}

/// Lets go of the unfinished requests that nobody will finish: a reply
/// without a call ends the turn, a broken one is asked for again.
pub struct Hold {
    aheads: Arc<Aheads>,
    talk: u64,
    pub keep: bool,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if !self.keep {
            self.aheads.let_go(self.talk);
        }
    }
}

/// The rest of a request whose beginning is there already.
pub struct Taken {
    /// Bytes that had gone before.
    pub early: usize,
    pub moved: Moved,
    answer: oneshot::Receiver<Option<reqwest::Result<reqwest::Response>>>,
    _task: Task,
}

impl Taken {
    /// `None` when it came to nothing and the request has to be sent whole.
    pub async fn answer(mut self) -> Option<reqwest::Result<reqwest::Response>> {
        (&mut self.answer).await.ok().flatten()
    }
}

/// Where the requests of a conversation go, and how fast.
#[derive(Clone)]
pub struct Way {
    pub client: reqwest::Client,
    pub talk: u64,
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub pace: f64,
    /// How long the last steps of the conversation are.
    pub ends: Vec<usize>,
}

type Measured = Arc<dyn Fn(f64) + Send + Sync>;

impl Aheads {
    #[cfg(test)]
    pub fn pace_in_tests(&self) -> Option<f64> {
        *self.pace.lock().unwrap()
    }

    #[cfg(not(test))]
    pub fn pace_in_tests(&self) -> Option<f64> {
        None
    }

    fn lane(&self, url: &str) -> Arc<Lane> {
        self.lanes.lock().unwrap().entry(url.to_string()).or_default().clone()
    }

    /// A request to `url` that is due goes out now.
    pub fn due(&self, url: &str) -> Due {
        let lane = self.lane(url);
        lane.0.lock().unwrap().0 += 1;
        Due(lane)
    }

    /// Whether anything that is not due may be on its way to `url`.
    pub fn underway(&self, url: &str) -> bool {
        self.held.lock().unwrap().iter().any(|h| h.url == url && !h.task.0.is_finished())
    }

    /// Whether requests after the next may set out for `url` too, where one
    /// of `bytes` goes at `pace`.
    pub fn stocks(&self, url: &str, bytes: usize, pace: f64) -> bool {
        #[cfg(test)]
        if self.no_stock.load(Ordering::SeqCst) {
            return false;
        }
        bytes as f64 >= pace * STOCK_WORTH && crate::swarm::is_local_endpoint(url) && self.ways.lock().unwrap().get(url).is_some_and(|ways| ways.takes && ways.gave_up < 2)
    }

    /// Nothing unfinished of this conversation is wanted any more: its turn
    /// is over or was stopped, or its history was changed.
    pub fn let_go(&self, talk: u64) {
        self.keepers.lock().unwrap().remove(&talk);
        self.held.lock().unwrap().retain(|h| h.talk != talk);
    }

    /// The connections they lie on are left.
    pub fn let_all_go(&self) {
        self.keepers.lock().unwrap().clear();
        self.held.lock().unwrap().clear();
    }

    /// Bytes that went for nothing since this was asked last.
    pub fn lost(&self) -> usize {
        self.lost.swap(0, Ordering::SeqCst)
    }

    /// Send `start`, for the request that will begin with it. `None` where
    /// that is not worth it. The ones after that one will begin with `later`:
    /// they get what the line has left over. `measured` hears how many bytes
    /// a second went.
    pub fn begin(self: &Arc<Self>, way: Way, start: Vec<u8>, later: Option<Vec<u8>>, measured: Measured) -> Option<Hold> {
        if (start.len() as f64) < way.pace * WORTH || self.ways.lock().unwrap().get(&way.url).is_some_and(|ways| ways.in_the_way >= 2) {
            return None;
        }
        self.keepers.lock().unwrap().remove(&way.talk);
        let start = Bytes::from(start);
        let mut mine = Vec::new();
        {
            let mut held = self.held.lock().unwrap();
            for one in std::mem::take(&mut *held) {
                if one.talk != way.talk { held.push(one) } else if one.url == way.url && !one.task.0.is_finished() { mine.push(one) }
            }
        }
        // What is in stock moves up: the one that is furthest is the next.
        mine.sort_by_key(|h| std::cmp::Reverse(h.gone.load(Ordering::SeqCst)));
        let mut left = start.len();
        let next = (0..mine.len()).find_map(|at| mine[at].grow(&start, true).map(|more| (at, more)));
        let next = match next {
            Some((at, more)) => {
                left = more;
                mine.remove(at)
            }
            None => self.set_out(&way, start.clone(), start.len(), 1, Some(measured)),
        };
        let later = later.map(Bytes::from);
        mine.retain(|h| later.as_ref().is_some_and(|later| h.grow(later, false).is_some()));
        self.ways.lock().unwrap().entry(way.url.clone()).or_default().carries(left, way.pace);
        self.held.lock().unwrap().extend(std::iter::once(next).chain(mine));
        let hold = Hold { aheads: self.clone(), talk: way.talk, keep: false };
        if let Some(later) = later {
            let talk = way.talk;
            let keeper = Task(tokio::spawn(self.clone().fill(way, later)));
            self.keepers.lock().unwrap().insert(talk, keeper);
        }
        Some(hold)
    }

    /// A request that sends the first `may` bytes of `known`, with room for
    /// the ends of so many `steps`.
    fn set_out(self: &Arc<Self>, way: &Way, known: Bytes, may: usize, steps: usize, measured: Option<Measured>) -> Held {
        let (ends, length) = {
            let mut ways = self.ways.lock().unwrap();
            let ways = ways.entry(way.url.clone()).or_default();
            (way.ends.iter().chain(&ways.ends).copied().collect::<Vec<_>>(), ways.length)
        };
        let room = length.then(|| steps * room_for(&ends, known.len()));
        let total = Arc::new(AtomicUsize::new(room.map_or(0, |room| known.len() + room)));
        let next = measured.is_some();
        let feed = Arc::new(Feed(Mutex::new(Fed { known, may, whole: false, next, waker: None })));
        let (gone, moved, due) = (Arc::new(AtomicUsize::new(0)), Moved::default(), Arc::new(Mutex::new(None)));
        let (go, come) = oneshot::channel();
        let upload = Upload { aheads: self.clone(), client: way.client.clone(), url: way.url.clone(), headers: way.headers.clone(), feed: feed.clone(), ends, total: total.clone(), gone: gone.clone(), moved: moved.clone(), lane: self.lane(&way.url), due: due.clone(), measured };
        let task = Task(tokio::spawn(upload.run(come)));
        Held { talk: way.talk, url: way.url.clone(), feed, total, go, gone, moved, due, task }
    }

    /// Fill the stock while the line has nothing else to carry, one after
    /// the other.
    async fn fill(self: Arc<Self>, way: Way, later: Bytes) {
        loop {
            let free = self.ways.lock().unwrap().get(&way.url).and_then(|ways| ways.free);
            if let Some(free) = free.filter(|free| *free > Instant::now()) {
                tokio::time::sleep_until(free.into()).await;
                continue;
            }
            if !self.stocks(&way.url, later.len(), way.pace) {
                return;
            }
            let (fed, stock) = {
                let mut held = self.held.lock().unwrap();
                held.retain(|h| !h.task.0.is_finished());
                let stock: Vec<Arc<Feed>> = held.iter().filter(|h| h.talk == way.talk).map(|h| h.feed.clone()).filter(|f| !f.0.lock().unwrap().next).collect();
                let fed = stock.iter().find_map(|feed| {
                    feed.change(|fed| {
                        let piece = (fed.known.len() - fed.may).min(PIECE);
                        fed.may += piece;
                        (piece > 0 && !fed.whole).then_some(piece)
                    })
                });
                (fed, stock.len())
            };
            let piece = match fed {
                Some(piece) => piece,
                None if stock < STOCK => {
                    let piece = later.len().min(PIECE);
                    let one = self.set_out(&way, later.clone(), piece, stock + 2, None);
                    self.held.lock().unwrap().push(one);
                    piece
                }
                None => return,
            };
            self.carries(&way.url, piece, way.pace);
        }
    }

    /// The line to `url` was given so many bytes.
    pub fn carries(&self, url: &str, bytes: usize, pace: f64) {
        self.ways.lock().unwrap().entry(url.to_string()).or_default().carries(bytes, pace);
    }

    /// The unfinished request that `whole` finishes, told to do so. Without
    /// one the others of the same conversation are of no use any more.
    pub fn take(&self, talk: Option<u64>, url: &str, whole: &Bytes) -> Option<Taken> {
        let (held, known) = {
            let mut held = self.held.lock().unwrap();
            held.retain(|h| !h.task.0.is_finished());
            let fits = |h: &Held| {
                let fed = h.feed.0.lock().unwrap();
                h.url == url && whole.get(fed.known.len()) == Some(&b',') && whole.starts_with(&fed.known)
            };
            let best = (0..held.len()).filter(|i| fits(&held[*i])).max_by_key(|i| (held[*i].feed.0.lock().unwrap().next, held[*i].gone.load(Ordering::SeqCst))).map(|i| held.swap_remove(i));
            // Those of the stock are for requests after this one, whose bytes
            // differ in places: `begin` sees whether they still fit.
            held.retain(|h| Some(h.talk) != talk || best.is_some());
            let best = best?;
            let known = best.feed.0.lock().unwrap().known.len();
            (best, known)
        };
        {
            let mut ways = self.ways.lock().unwrap();
            let ends = &mut ways.entry(url.to_string()).or_default().ends;
            if ends.len() == ENDS {
                ends.pop_front();
            }
            ends.push_back(whole.len() - known);
        }
        let (answer, heard) = oneshot::channel();
        let early = held.gone.load(Ordering::SeqCst).min(known);
        // Now it is due itself, and whatever kept it waiting does no more.
        *held.due.lock().unwrap() = Some(self.due(url));
        self.lane(url).wake();
        held.go.send(Go { whole: whole.clone(), answer }).ok()?;
        Some(Taken { early, moved: held.moved, answer: heard, _task: held.task })
    }

    /// How long the answer to a request that set out early may take, which is
    /// `line` on its way and which the server reads in `reading` at most;
    /// where that is not known, the `longest` it ever took counts. `None`
    /// while there is nothing to tell by. A server that lives may have others
    /// to answer first, and to give it up means to stand in its queue again:
    /// so it is three times that long and the longest wait on top. A guess
    /// that was wrong is not repeated.
    pub fn patience(&self, url: &str, line: Duration, reading: Option<Duration>, longest: Option<Duration>, least: Duration) -> Option<Duration> {
        let slow = self.ways.lock().unwrap().get(url).map_or(0, |ways| ways.slow);
        let whole = line + reading.or(longest)?;
        Some(least.max(whole * 3 + longest.unwrap_or_default()).saturating_mul(1 << slow.min(16)))
    }

    /// One was not answered for so long.
    pub fn gave_up(&self, url: &str, after: Duration) {
        self.ways.lock().unwrap().entry(url.to_string()).or_default().given_up = Some(after);
    }

    /// A request to `url` was answered after so long. If one had just been
    /// given up, that tells whether its line was dead or the server slow.
    pub fn heard(&self, url: &str, after: Duration) {
        let mut ways = self.ways.lock().unwrap();
        let ways = ways.entry(url.to_string()).or_default();
        if let Some(limit) = ways.given_up.take() {
            ways.slow = if after * 2 >= limit { ways.slow + 1 } else { 0 };
        }
    }

    /// Another request to `url` waits: whatever is unfinished there may be
    /// in its way. True when there was something.
    pub fn make_way(&self, url: &str) -> bool {
        let mut held = self.held.lock().unwrap();
        let before = held.len();
        held.retain(|h| h.url != url);
        held.len() < before
    }

    /// It was answered so long after that.
    pub fn answered_after(&self, url: &str, making_way: Duration) {
        let mut ways = self.ways.lock().unwrap();
        let ways = ways.entry(url.to_string()).or_default();
        ways.in_the_way = if making_way < MADE_WAY { ways.in_the_way + 1 } else { 0 };
    }
}

/// How much room to leave for an end nobody knows yet: what does not fit is
/// sent whole, and what is not used goes out as spaces. `ends` are the steps
/// this conversation holds, known also when it was just taken up again, and
/// those that were seen: a picture put away since was as long as it was.
fn room_for(ends: &[usize], whole: usize) -> usize {
    let room = |end: usize| end + end / 4 + 2 * SPACES;
    let cost = |room: usize| ends.iter().map(|end| if end + SPACES <= room { room } else { whole }).sum::<usize>();
    ends.iter().map(|end| room(*end)).chain([64 * 1024]).min_by_key(|room| cost(*room)).unwrap_or(64 * 1024)
}

struct Upload {
    aheads: Arc<Aheads>,
    client: reqwest::Client,
    url: String,
    headers: reqwest::header::HeaderMap,
    feed: Arc<Feed>,
    /// How long such ends were.
    ends: Vec<usize>,
    /// The length the server is told first; 0: none.
    total: Arc<AtomicUsize>,
    gone: Arc<AtomicUsize>,
    moved: Moved,
    lane: Arc<Lane>,
    due: Arc<Mutex<Option<Due>>>,
    measured: Option<Measured>,
}

impl Upload {
    async fn run(self, mut come: oneshot::Receiver<Go>) {
        let until = tokio::time::Instant::now() + LONGEST;
        for _ in 0..TRIES {
            let began = Instant::now();
            self.gone.store(0, Ordering::SeqCst);
            let mut count = Count { gone: self.gone.clone(), lost: self.aheads.lost.clone(), used: false };
            let body = Waiting {
                feed: self.feed.clone(),
                at: 0,
                sign: Box::pin(tokio::time::sleep(SIGN_OF_LIFE)),
                spaces: 0,
                total: Some(self.total.load(Ordering::SeqCst)).filter(|total| *total > 0),
                gone: self.gone.clone(),
                moved: self.moved.clone(),
                lane: self.lane.clone(),
                due: self.due.clone(),
                waited: false,
                from: None,
                measured: self.measured.clone(),
            };
            let told = body.total;
            let request = self.client.post(&self.url).headers(self.headers.clone()).body(reqwest::Body::wrap(body)).send();
            tokio::pin!(request);
            let go = tokio::select! {
                biased;
                go = &mut come => go,
                over = &mut request => {
                    let (may, next) = { let fed = self.feed.0.lock().unwrap(); (fed.may, fed.next) };
                    match over {
                        // One of the stock is not begun anew: it would take
                        // the line from what is due.
                        _ if !next => {
                            self.way(|ways| ways.gave_up += 1);
                            return;
                        }
                        // The server gives a request only so long.
                        Err(_) if self.gone.load(Ordering::SeqCst) >= may && began.elapsed() >= SOON => {}
                        // It answers or hangs up before it has the whole:
                        // that is a no.
                        _ if told.is_none() => self.wants_length(),
                        _ => return,
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(until) => return,
            };
            let Ok(Go { whole, answer }) = go else { return };
            if told.is_some_and(|total| whole.len() + SPACES > total) {
                return;
            }
            self.feed.change(|fed| (fed.may, fed.known, fed.whole) = (whole.len(), whole, true));
            let answered = request.await;
            let no = answered.as_ref().map_or(true, |r| matches!(r.status().as_u16(), 400 | 408 | 411 | 413 | 422 | 501));
            if !no {
                count.used = true;
                self.way(|ways| (ways.takes, ways.gave_up) = (true, 0));
            } else if told.is_none() && answered.is_ok() {
                self.wants_length();
            }
            let _ = answer.send((!no).then_some(answered));
            return;
        }
    }

    fn way(&self, change: impl FnOnce(&mut Ways)) {
        change(self.aheads.ways.lock().unwrap().entry(self.url.clone()).or_default());
    }

    fn wants_length(&self) {
        let known = self.feed.0.lock().unwrap().known.len();
        self.way(|ways| ways.length = true);
        self.total.store(known + room_for(&self.ends, known), Ordering::SeqCst);
    }
}

/// Counts what went for nothing, however an upload ends.
struct Count {
    gone: Arc<AtomicUsize>,
    lost: Arc<AtomicUsize>,
    used: bool,
}

impl Drop for Count {
    fn drop(&mut self) {
        if !self.used {
            self.lost.fetch_add(self.gone.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }
}

/// A body whose end comes later.
struct Waiting {
    feed: Arc<Feed>,
    /// So much of the request itself has gone.
    at: usize,
    sign: Pin<Box<tokio::time::Sleep>>,
    spaces: usize,
    /// The length the server was told; what is over at the end is spaces.
    total: Option<usize>,
    /// With the spaces.
    gone: Arc<AtomicUsize>,
    moved: Moved,
    lane: Arc<Lane>,
    /// Held from when this one is due until all of it has gone.
    due: Arc<Mutex<Option<Due>>>,
    /// It gave way once: how fast it went says nothing about the line.
    waited: bool,
    /// When the buffers were full, and how much had gone by then.
    from: Option<(Instant, usize)>,
    measured: Option<Measured>,
}

/// What a body may do now.
enum Now {
    Send { piece: Bytes, last: bool, whole: bool },
    /// Everything has gone.
    Done,
    /// At the end of a message, where a space may stand, or in the middle.
    Wait { between: bool },
}

impl Waiting {
    fn over(&self) -> usize {
        self.total.map_or(0, |total| total.saturating_sub(self.gone.load(Ordering::SeqCst)))
    }

    fn goes(&self, piece: Bytes) -> Poll<Option<Result<http_body::Frame<Bytes>, std::io::Error>>> {
        self.gone.fetch_add(piece.len(), Ordering::SeqCst);
        *self.moved.lock().unwrap() = Some(Instant::now());
        if http_body::Body::is_end_stream(self) {
            self.due.lock().unwrap().take();
        }
        Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }

    fn now(&self, cx: &Context<'_>) -> Now {
        let mut fed = self.feed.0.lock().unwrap();
        if self.at < fed.may {
            let to = fed.may.min(self.at + PIECE);
            return Now::Send { piece: fed.known.slice(self.at..to), last: to == fed.known.len(), whole: fed.whole };
        }
        if fed.whole {
            return Now::Done;
        }
        fed.waker = Some(cx.waker().clone());
        Now::Wait { between: self.at == fed.known.len() }
    }
}

impl http_body::Body for Waiting {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        static SPACE: [u8; PIECE] = [b' '; PIECE];
        loop {
            match self.now(cx) {
                Now::Send { piece, last, whole } => {
                    let mine = self.due.lock().unwrap().is_some();
                    if !mine && self.lane.taken(cx) {
                        self.waited = true;
                        if self.sign.as_mut().poll(cx).is_pending() {
                            return Poll::Pending;
                        }
                        self.sign.as_mut().reset(tokio::time::Instant::now() + SIGN_OF_LIFE);
                    }
                    let gone = self.gone.load(Ordering::SeqCst);
                    match (self.from, self.measured.clone()) {
                        _ if self.waited => {}
                        (None, Some(_)) if gone >= BUFFERED && !whole => self.from = Some((Instant::now(), gone)),
                        (Some((since, before)), Some(measured)) if last && !whole && gone - before >= BUFFERED => {
                            measured((gone - before) as f64 / since.elapsed().as_secs_f64().max(0.001));
                        }
                        _ => {}
                    }
                    self.at += piece.len();
                    return self.goes(piece);
                }
                Now::Done => {
                    return match self.over() {
                        0 => Poll::Ready(None),
                        over => self.goes(Bytes::from_static(&SPACE[..over.min(PIECE)])),
                    };
                }
                Now::Wait { between } => {
                    if self.sign.as_mut().poll(cx).is_pending() {
                        return Poll::Pending;
                    }
                    self.sign.as_mut().reset(tokio::time::Instant::now() + SIGN_OF_LIFE);
                    if between && self.spaces < SPACES {
                        self.spaces += 1;
                        return self.goes(Bytes::from_static(b" "));
                    }
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        let fed = self.feed.0.lock().unwrap();
        fed.whole && self.at == fed.known.len() && self.over() == 0
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.total.map_or_else(http_body::SizeHint::new, |_| http_body::SizeHint::with_exact(self.over() as u64))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.due.lock().unwrap().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Protocol, ProviderConfig};
    use crate::models::{CallOptions, Lane};
    use crate::provider::{Block, ChatRequest, Message, ProviderClient, ToolDef};
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// How a server takes requests.
    #[derive(Clone, Copy)]
    struct Kind {
        /// Bytes a second each connection carries.
        rate: usize,
        /// Whether it takes a body of a length it is not told.
        chunks: bool,
        /// A request has to be there after so long.
        deadline: Duration,
        /// It reads one request at a time.
        single: bool,
        /// So long nothing comes of the answer.
        thinks: Duration,
        /// Its connections stay open for the next request.
        lasting: bool,
        /// The model writes until the next request is on its way.
        follows: bool,
        /// All connections together carry no more than the rate.
        shared: bool,
    }

    const PLAIN: Kind = Kind { rate: 2_000_000, chunks: true, deadline: Duration::from_secs(60), single: false, thinks: Duration::ZERO, lasting: false, follows: false, shared: false };

    #[derive(Clone, Default)]
    struct Seen {
        /// Every whole request: its body and whether its length was told.
        whole: Arc<Mutex<Vec<(Value, bool)>>>,
        hung_up: Arc<AtomicUsize>,
        /// Connections so far, and how many of them a dead line took along.
        opened: Arc<AtomicUsize>,
        dead: Arc<AtomicUsize>,
        /// Bytes of a body that came over each connection.
        brought: Arc<Mutex<Vec<usize>>>,
        /// The connection each whole request came over.
        over: Arc<Mutex<Vec<usize>>>,
        /// Answers that ended before the next request was on its way.
        alone: Arc<AtomicUsize>,
    }

    async fn server(kind: Kind) -> (String, Seen) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(32 * 1024).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(64).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (seen, turn, line) = (Seen::default(), Arc::new(tokio::sync::Mutex::new(())), Arc::new(tokio::sync::Mutex::new(())));
        let to = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                to.brought.lock().unwrap().push(0);
                let number = to.opened.fetch_add(1, Ordering::SeqCst);
                let (seen, turn, line) = (to.clone(), turn.clone(), line.clone());
                tokio::spawn(async move {
                    let _turn = if kind.single { Some(turn.lock().await) } else { None };
                    while one(&mut stream, kind, &seen, number, &line).await.is_some() && kind.lasting {}
                    let _ = stream.shutdown().await;
                });
            }
        });
        (url, seen)
    }

    /// Reads one request and answers it with a call, or with a text when
    /// asked for nothing else.
    async fn one(stream: &mut tokio::net::TcpStream, kind: Kind, seen: &Seen, number: usize, line: &tokio::sync::Mutex<()>) -> Option<()> {
        let until = tokio::time::Instant::now() + kind.deadline;
        let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.ok()?;
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap().to_lowercase();
        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok());
        if length.is_none() && !kind.chunks {
            stream.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await.ok()?;
            return None;
        }
        let (mut raw, mut part, started) = (Vec::new(), vec![0u8; 16 * 1024], Instant::now());
        while length.map_or(!raw.ends_with(b"0\r\n\r\n"), |length| raw.len() < length) {
            let Ok(got) = tokio::time::timeout_at(until, stream.read(&mut part)).await else {
                seen.hung_up.fetch_add(1, Ordering::SeqCst);
                return None;
            };
            let got = got.ok().filter(|n| *n > 0)?;
            raw.extend_from_slice(&part[..got]);
            seen.brought.lock().unwrap()[number] = raw.len();
            if kind.shared {
                let _line = line.lock().await;
                tokio::time::sleep(Duration::from_secs_f64(got as f64 / kind.rate as f64)).await;
                continue;
            }
            let due = Duration::from_secs_f64(raw.len() as f64 / kind.rate as f64);
            tokio::time::sleep(due.saturating_sub(started.elapsed())).await;
        }
        if length.is_none() {
            let (mut plain, mut at) = (Vec::new(), 0);
            loop {
                let end = at + raw[at..].windows(2).position(|w| w == b"\r\n").unwrap();
                let size = usize::from_str_radix(std::str::from_utf8(&raw[at..end]).unwrap(), 16).unwrap();
                if size == 0 {
                    break;
                }
                plain.extend_from_slice(&raw[end + 2..end + 2 + size]);
                at = end + 2 + size + 2;
            }
            raw = plain;
        }
        if number < seen.dead.load(Ordering::SeqCst) {
            return std::future::pending().await;
        }
        tokio::time::sleep(kind.thinks).await;
        let body: Value = serde_json::from_slice(&raw).expect("a whole request is JSON");
        let openai = head.contains("chat/completions");
        let talk = body["messages"].to_string().contains("just say it");
        seen.whole.lock().unwrap().push((body.clone(), length.is_some()));
        seen.over.lock().unwrap().push(number);
        let how = if kind.lasting { "transfer-encoding: chunked" } else { "connection: close" };
        stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n{how}\r\n\r\n").as_bytes()).await.ok()?;
        // The model writes for a while.
        if kind.follows {
            let next = async {
                while seen.brought.lock().unwrap()[number + 1..].iter().all(|bytes| *bytes == 0) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            if tokio::time::timeout(Duration::from_secs(30), next).await.is_err() {
                seen.alone.fetch_add(1, Ordering::SeqCst);
            }
        } else {
            // Or for as long as it is told.
            let long = body["messages"].to_string().rsplit("writes for ").next().and_then(|t| t.split(' ').next()?.parse().ok()).unwrap_or(1200);
            tokio::time::sleep(Duration::from_millis(long)).await;
        }
        let events = match (openai, talk) {
            (true, _) => vec![json!({"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c", "type": "function", "function": {"name": "Look", "arguments": "{}"}}]}, "finish_reason": "tool_calls"}]})],
            (_, true) => vec![json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": "yes"}}), json!({"type": "message_stop"})],
            _ => vec![
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "c", "name": "Look", "input": {}}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 5}}),
                json!({"type": "message_stop"}),
            ],
        };
        let mut out: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        if openai {
            out += "data: [DONE]\n\n";
        }
        if kind.lasting {
            out = format!("{:x}\r\n{out}\r\n0\r\n\r\n", out.len());
        }
        stream.write_all(out.as_bytes()).await.ok()
    }

    fn client(url: &str, protocol: Protocol, pace: Option<f64>) -> ProviderClient {
        let client = ProviderClient::new(ProviderConfig { protocol, base_url: url.into(), auth: Some("none".into()), model: "m".into(), ..ProviderConfig::default() }).unwrap();
        *client.ahead.pace.lock().unwrap() = pace;
        // Only where a test is about them do more than the next one set out.
        client.ahead.no_stock.store(true, Ordering::SeqCst);
        client
    }

    fn main_call() -> CallOptions {
        CallOptions { goes_on: true, ..CallOptions::lane(Lane::Main) }
    }

    fn step(id: usize, result: &str) -> [Message; 2] {
        [
            Message::assistant_blocks(vec![Block::Thinking { thinking: format!("thought {id}"), signature: None, field: None, raw: None }, Block::ToolUse { id: format!("t{id}"), name: "Look".into(), input: json!({"at": id}) }]),
            Message::user_blocks(vec![
                Block::ToolResult { tool_use_id: format!("t{id}"), content: result.into(), is_error: false },
                Block::Image { media_type: "image/png".into(), data: "QUJD".repeat(500), source: format!("{id}.png"), width: 64, height: 64 },
            ]),
        ]
    }

    /// A talk of a few megabytes with a call in it, `steps` long, `pause`
    /// after each reply. How long each request waited for its answer.
    async fn talk(client: &ProviderClient, steps: usize, pause: Duration) -> Vec<(Duration, f64)> {
        let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
        let mut request = ChatRequest::new("m", "You are Meccha.", vec![Message::user_text("x y ".repeat(500_000))], tools, 1_000);
        let mut waits = Vec::new();
        for id in 0..steps {
            let started = Instant::now();
            let reply = client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
            // The model writes for 1.2 s in every one.
            waits.push((started.elapsed().saturating_sub(Duration::from_millis(1200)), reply.late));
            request.messages.extend(step(id, "seen"));
            tokio::time::sleep(pause).await;
        }
        waits
    }

    /// Waits until what is known of the next request lies at the server, and
    /// says how many connections there were by then: a request that comes over
    /// a later one was sent anew. Goes by what happened, not by seconds.
    async fn lies_there(client: &ProviderClient, seen: &Seen) -> usize {
        let known = client.ahead.held.lock().unwrap().iter().find(|h| h.feed.0.lock().unwrap().next).expect("none had set out early").feed.0.lock().unwrap().known.len();
        assert!(known > 1_900_000, "only {known} bytes set out early");
        let there = async {
            while seen.brought.lock().unwrap().last().unwrap() * 10 < known * 9 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), there).await.expect("it did not arrive before it was due");
        seen.opened.load(Ordering::SeqCst)
    }

    /// What arrives is the same with and without; only when differs.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_next_request_is_there_when_it_is_due_and_says_the_same() {
        for (protocol, chunks) in [(Protocol::Anthropic, true), (Protocol::Anthropic, false), (Protocol::Openai, true), (Protocol::Openai, false)] {
            let (url, plain) = server(Kind { chunks, ..PLAIN }).await;
            talk(&client(&url, protocol, None), 3, Duration::ZERO).await;
            let (url, seen) = server(Kind { chunks, follows: true, ..PLAIN }).await;
            let client = client(&url, protocol, Some(2e6));
            let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
            let mut request = ChatRequest::new("m", "You are Meccha.", vec![Message::user_text("x y ".repeat(500_000))], tools, 1_000);
            let mut opened = Vec::new();
            for id in 0..3 {
                client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
                request.messages.extend(step(id, "seen"));
                opened.push(lies_there(&client, &seen).await);
            }
            let bodies = |seen: &Seen| seen.whole.lock().unwrap().iter().map(|(body, _)| body.clone()).collect::<Vec<_>>();
            assert_eq!(bodies(&seen), bodies(&plain), "{protocol:?} {chunks}");
            assert_eq!(seen.whole.lock().unwrap().iter().map(|(_, told)| *told).collect::<Vec<_>>(), if chunks { vec![true, false, false] } else { vec![true, true, true] });
            assert_eq!(seen.alone.load(Ordering::SeqCst), 0, "{protocol:?} {chunks}: set out only after the answer");
            let over = seen.over.lock().unwrap().clone();
            assert!(over[1] < opened[0] && over[2] < opened[1], "{protocol:?} {chunks}: sent anew, {over:?} {opened:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_that_begins_otherwise_or_ends_the_turn_goes_out_whole() {
        let (url, seen) = server(PLAIN).await;
        let client = client(&url, Protocol::Anthropic, Some(2e6));
        let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object"}))];
        let mut request = ChatRequest::new("m", "s", vec![Message::user_text("x y ".repeat(300_000))], tools, 1_000);
        client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        assert_eq!(client.ahead.held.lock().unwrap().len(), 1);
        // The history was rewritten meanwhile.
        request.messages[0] = Message::user_text("just say it");
        request.messages.extend(step(0, "seen"));
        let reply = client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        assert_eq!((reply.late, reply.text().as_str()), (1.0, "yes"));
        assert_eq!(seen.whole.lock().unwrap().len(), 2);
        // An answer without a call: nothing follows it by itself.
        client.ahead.held.lock().unwrap().clear();
        *client.ahead.pace.lock().unwrap() = Some(1.0);
        client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        assert!(client.ahead.held.lock().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_waits_only_so_long_for_a_request_still_gets_it() {
        let (url, seen) = server(Kind { deadline: Duration::from_secs(3), ..PLAIN }).await;
        // Longer than the server waits, so it is begun a second time.
        let waits = talk(&client(&url, Protocol::Anthropic, Some(2e6)), 2, Duration::from_secs(4)).await;
        assert_eq!(seen.whole.lock().unwrap().len(), 2, "{waits:?}");
        assert!(seen.hung_up.load(Ordering::SeqCst) >= 1 && waits[1].0 < Duration::from_millis(600), "{waits:?}");
    }

    /// A tool that asks the model something itself, at a server that reads
    /// one request at a time: the unfinished one must not hold it up.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_makes_way_for_a_request_that_waits() {
        let (url, _) = server(Kind { single: true, ..PLAIN }).await;
        let client = client(&url, Protocol::Anthropic, Some(2e6));
        for round in 0..3 {
            talk(&client, 1, Duration::ZERO).await;
            assert_eq!(client.ahead.held.lock().unwrap().len(), usize::from(round < 2), "round {round}");
            let ask = ChatRequest::new("m", "s", vec![Message::user_text("just say it")], Vec::new(), 100);
            let reply = tokio::time::timeout(Duration::from_secs(8), client.stream_with_options(&ask, CallOptions::lane(Lane::Side), &|_| {}, &|_| {})).await.expect("held up for good");
            assert_eq!(reply.unwrap().text(), "yes");
        }
    }

    /// More or less thought, another limit: the messages are the same.
    #[test]
    fn what_changes_from_step_to_step_stands_behind_the_messages() {
        let told = json!([{"role": "user", "content": "x"}, {"role": "assistant", "content": "y"}, {"role": "user", "content": "z"}]);
        let next = json!({"model": "m", "max_tokens": 9, "stream": true, "system": "s", "tools": [], "thinking": {"type": "enabled"}, "messages": told});
        let mut real = next.clone();
        real["max_tokens"] = json!(7);
        real.as_object_mut().unwrap().remove("thinking");
        real["messages"][2]["content"] = json!("something else");
        let (start, whole) = (beginning(&next, 2).unwrap(), laid_out(&real).unwrap());
        assert!(whole.starts_with(&start) && whole[start.len()] == b',', "{}", String::from_utf8_lossy(&whole));
        assert_eq!(serde_json::from_slice::<Value>(&whole).unwrap(), real);
    }

    /// A conversation taken up again: nothing was seen of its ends yet, but
    /// it holds steps with pictures, and the next one brings another.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_conversation_with_pictures_has_room_for_the_next_one() {
        let picture = |id: usize| {
            let mut step = step(id, "seen");
            if let Block::Image { data, .. } = &mut step[1].content[1] {
                *data = "QUJD".repeat(25_000);
            }
            step
        };
        for protocol in [Protocol::Anthropic, Protocol::Openai] {
            let (url, seen) = server(Kind { chunks: false, ..PLAIN }).await;
            let client = client(&url, protocol, Some(2e6));
            let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object"}))];
            let mut request = ChatRequest::new("m", "s", vec![Message::user_text("x y ".repeat(500_000))], tools, 1_000);
            request.messages.extend((0..4).flat_map(|id| if id == 1 { picture(id) } else { step(id, "seen") }));
            let body = match protocol {
                Protocol::Anthropic => client.anthropic_body(&request, main_call(), &client.profile("m")).0,
                Protocol::Openai => client.openai_body(&request, main_call(), &client.profile("m")).0,
            };
            let known = steps(&body, 0);
            assert!(known.len() == 4 && known[2] > 100_000 && known[0] < 5_000, "{known:?}");
            client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
            request.messages.extend(picture(4));
            let opened = lies_there(&client, &seen).await;
            client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
            let over = seen.over.lock().unwrap().clone();
            assert!(over.len() == 2 && over[1] < opened, "{protocol:?}: sent anew, {over:?} {opened}");
        }
    }

    /// Two conversations on one line: what is not due stands still, but for a
    /// sign of life, until what is due has gone, or until it is due itself.
    #[tokio::test]
    async fn what_is_not_due_gives_way_to_what_is() {
        use http_body::Body as _;
        let aheads = Aheads::default();
        let due = Arc::new(Mutex::new(None));
        let feed = Fed { known: Bytes::from(vec![b'x'; 10 * PIECE]), may: 10 * PIECE, whole: false, next: true, waker: None };
        let mut body = Box::pin(Waiting {
            feed: Arc::new(Feed(Mutex::new(feed))),
            at: 0,
            sign: Box::pin(tokio::time::sleep(SIGN_OF_LIFE)),
            spaces: 0,
            total: None,
            gone: Arc::default(),
            moved: Moved::default(),
            lane: aheads.lane("a"),
            due: due.clone(),
            waited: false,
            from: None,
            measured: None,
        });
        // How much goes before it stands still.
        let mut goes = async |most: usize| {
            let mut bytes = 0;
            while bytes < most * PIECE {
                let piece = std::future::poll_fn(|cx| body.as_mut().poll_frame(cx));
                let Ok(piece) = tokio::time::timeout(Duration::from_millis(100), piece).await else { break };
                bytes += piece.unwrap().unwrap().into_data().unwrap().len();
            }
            bytes / PIECE
        };
        assert_eq!(goes(2).await, 2);
        let elsewhere = aheads.due("b");
        assert_eq!(goes(1).await, 1, "another server's line is another line");
        let (one, two) = (aheads.due("a"), aheads.due("a"));
        assert_eq!(goes(9).await, 0);
        tokio::time::sleep(SIGN_OF_LIFE).await;
        assert_eq!(goes(9).await, 1, "a sign of life");
        drop(one);
        assert_eq!(goes(9).await, 0, "the other one still goes out");
        drop(two);
        assert_eq!(goes(1).await, 1);
        let three = aheads.due("a");
        assert_eq!(goes(9).await, 0);
        *due.lock().unwrap() = Some(aheads.due("a"));
        assert_eq!(goes(9).await, 5, "it is due itself");
        drop((three, elsewhere));
    }

    /// The one that waits is woken, not only found free when asked.
    #[tokio::test]
    async fn the_line_is_free_again_as_soon_as_the_last_that_is_due_has_gone() {
        let aheads = Arc::new(Aheads::default());
        let due = aheads.due("a");
        let lane = aheads.lane("a");
        let waits = tokio::spawn(std::future::poll_fn(move |cx| if lane.taken(cx) { Poll::Pending } else { Poll::Ready(()) }));
        tokio::task::yield_now().await;
        let (body, _) = super::super::upload::measured(vec![b'x'; 3 * PIECE], Some(due));
        let mut body = Box::pin(body);
        for piece in 0..3 {
            assert!(!waits.is_finished(), "after {piece}");
            std::future::poll_fn(|cx| http_body::Body::poll_frame(body.as_mut(), cx)).await.unwrap().unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), waits).await.expect("nobody woke it").unwrap();
    }

    /// Sending what is due takes longer than a request that has arrived may
    /// wait before others make way: what the other conversation has on its
    /// way is still used.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_long_upload_of_another_conversation_throws_nothing_away() {
        let (url, seen) = server(PLAIN).await;
        let client = client(&url, Protocol::Anthropic, Some(2e6));
        let ask = |name: &str, size: usize| {
            let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
            ChatRequest::new("m", "s", vec![Message::user_text(format!("{name} {}", "x y ".repeat(size / 4)))], tools, 1_000)
        };
        let mut one = ask("one", 4_000_000);
        client.stream_with_options(&one, main_call(), &|_| {}, &|_| {}).await.unwrap();
        let other = ask("other", 7_000_000);
        client.stream_with_options(&other, CallOptions::lane(Lane::Side), &|_| {}, &|_| {}).await.unwrap();
        one.messages.extend(step(0, "seen"));
        client.stream_with_options(&one, main_call(), &|_| {}, &|_| {}).await.unwrap();
        // First, its successor, the other one, and nothing sent anew.
        assert_eq!(*seen.over.lock().unwrap(), [0, 2, 1]);
    }

    /// The line dies while a request lies waiting on it, and nothing says so.
    /// The connection the last answer came over went the same way.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_line_that_died_meanwhile_is_left_for_a_new_one() {
        let (url, seen) = server(Kind { lasting: true, ..PLAIN }).await;
        let mut client = client(&url, Protocol::Anthropic, Some(2e6));
        (client.retry.quiet, client.retry.stall) = (Duration::from_secs(1), Duration::from_secs(30));
        let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
        let mut request = ChatRequest::new("m", "s", vec![Message::user_text("x y ".repeat(500_000))], tools, 1_000);
        client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        let before = seen.opened.load(Ordering::SeqCst);
        assert!(before >= 2, "none had set out early");
        seen.dead.store(before, Ordering::SeqCst);
        request.messages.extend(step(0, "seen"));
        let started = Instant::now();
        let reply = tokio::time::timeout(Duration::from_secs(20), client.stream_with_options(&request, main_call(), &|_| {}, &|_| {})).await.expect("held up by a dead line");
        assert!(reply.unwrap().has_calls() && started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
        assert_eq!(seen.whole.lock().unwrap().len(), 2);
        assert!(seen.opened.load(Ordering::SeqCst) > before);
        assert_eq!(client.ahead.ways.lock().unwrap().values().next().unwrap().slow, 0, "it was the line, not the server");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_is_only_slow_is_waited_for() {
        let (url, seen) = server(Kind { thinks: Duration::from_secs(4), ..PLAIN }).await;
        let mut client = client(&url, Protocol::Anthropic, Some(2e6));
        client.retry.quiet = Duration::from_secs(1);
        let waits = talk(&client, 3, Duration::ZERO).await;
        assert_eq!(seen.whole.lock().unwrap().len(), 3, "asked twice: {waits:?}");
    }

    /// The server is known to give signs of life, so its silence is soon a
    /// bad sign; but it has none to give while the request is on its way.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_line_is_no_silence_of_the_server() {
        let (url, seen) = server(Kind { rate: 1_000_000, ..PLAIN }).await;
        let mut client = client(&url, Protocol::Anthropic, Some(1e6));
        client.retry.quiet = Duration::from_secs(3);
        client.models.note_signs("m", crate::provider::silence::Signs { before: true, ..Default::default() });
        let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
        let mut request = ChatRequest::new("m", "s", vec![Message::user_text("x y ".repeat(1_500_000))], tools, 1_000);
        client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        request.messages.extend(step(0, "seen"));
        let started = Instant::now();
        let reply = client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
        assert!(reply.late < 1.0 && started.elapsed() > client.retry.quiet, "{} {:?}", reply.late, started.elapsed());
        assert_eq!(seen.whole.lock().unwrap().len(), 2);
    }

    #[test]
    fn the_wait_for_an_answer_follows_what_has_to_be_read() {
        let secs = Duration::from_secs;
        let (aheads, least) = (Aheads::default(), secs(600));
        let wait = |line, reading, longest| aheads.patience("a", secs(line), reading, longest, least);
        assert_eq!(wait(12, None, None), None, "nothing to tell by");
        // Measured: 260,000 tokens read in 96 s. Two others as long before
        // it take 289 s.
        assert_eq!(wait(14, Some(secs(96)), None), Some(least));
        // A million tokens; with two others 1,110 s.
        assert_eq!(wait(53, Some(secs(370)), None), Some(secs(1_269)));
        // It was busy for longer than that once.
        assert_eq!(wait(14, Some(secs(96)), Some(secs(500))), Some(secs(830)));
        // Not known how fast it reads: as long as it ever took counts.
        assert_eq!(wait(12, None, Some(secs(338))), Some(secs(1_388)));
        // It was only slow: next time twice as long. It was the line: not.
        aheads.gave_up("a", least);
        aheads.heard("a", secs(320));
        assert_eq!(wait(14, Some(secs(96)), None), Some(least * 2));
        aheads.gave_up("a", least * 2);
        aheads.heard("a", secs(20));
        assert_eq!(wait(14, Some(secs(96)), None), Some(least));
    }

    /// A long answer, then short ones: the line had time for all of them.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_the_line_has_left_over_goes_into_the_requests_after_the_next() {
        for chunks in [true, false] {
            let mut said = Vec::new();
            for stock in [false, true] {
                let (url, seen) = server(Kind { chunks, shared: true, ..PLAIN }).await;
                let client = client(&url, Protocol::Anthropic, Some(1.8e6));
                let tools = vec![ToolDef::new("Look", "Looks.", json!({"type": "object", "properties": {}}))];
                let mut request = ChatRequest::new("m", "You are Meccha.", vec![Message::user_text("x y ".repeat(500_000))], tools, 1_000);
                client.ahead.no_stock.store(!stock, Ordering::SeqCst);
                let mut waits = Vec::new();
                for (id, long) in [1500, 6000, 50, 50, 50].into_iter().enumerate() {
                    request.messages.extend(step(id, &format!("writes for {long} ms")));
                    let started = Instant::now();
                    let reply = client.stream_with_options(&request, main_call(), &|_| {}, &|_| {}).await.unwrap();
                    waits.push((started.elapsed().saturating_sub(Duration::from_millis(long)), reply.late));
                }
                // 2 MB take a second. The third had the long answer's time.
                assert!(waits[2].0 < Duration::from_millis(700), "{chunks} {stock}: {waits:?}");
                for (wait, _) in &waits[3..] {
                    assert_eq!(*wait < Duration::from_millis(700), stock, "{chunks} {stock}: {waits:?}");
                }
                said.push(seen.whole.lock().unwrap().iter().map(|(body, _)| body.clone()).collect::<Vec<_>>());
            }
            assert!(said[0] == said[1], "the server was told something else");
        }
    }

    /// What is in stock never slows down what is due, and one that a server
    /// gives up is not begun anew for ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_stock_takes_only_what_is_left_over() {
        let (url, _) = server(Kind { shared: true, deadline: Duration::from_secs(4), ..PLAIN }).await;
        let client = client(&url, Protocol::Anthropic, Some(1.8e6));
        client.ahead.no_stock.store(false, Ordering::SeqCst);
        // The line never has time: each answer is shorter than an upload.
        let waits = talk(&client, 4, Duration::ZERO).await;
        assert!(waits[1..].iter().all(|w| w.0 < Duration::from_millis(700)), "{waits:?}");
        let url = client.ahead.ways.lock().unwrap().keys().next().unwrap().clone();
        assert!(client.ahead.stocks(&url, 2_000_000, 1.8e6));
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(!client.ahead.stocks(&url, 2_000_000, 1.8e6), "given up twice, and still in stock");
    }

    /// Only where the line holds the work up, and never to a server that is
    /// not on one's own network.
    #[test]
    fn only_a_slow_line_to_ones_own_server_gets_a_stock() {
        let aheads = Aheads::default();
        for url in ["http://192.168.1.20:8731/v1/messages", "https://api.example.com/v1/messages"] {
            assert!(!aheads.stocks(url, 9_000_000, 2e5), "it has not taken one yet");
            aheads.ways.lock().unwrap().entry(url.into()).or_default().takes = true;
        }
        assert!(aheads.stocks("http://192.168.1.20:8731/v1/messages", 9_000_000, 2e5));
        assert!(!aheads.stocks("http://192.168.1.20:8731/v1/messages", 9_000_000, 1.2e7));
        assert!(!aheads.stocks("https://api.example.com/v1/messages", 9_000_000, 2e5));
    }

    /// Stopped, or the history changed: all of it closes at once, and what
    /// went for nothing is counted.
    #[tokio::test(flavor = "multi_thread")]
    async fn what_nobody_will_finish_is_closed_at_once() {
        let (url, seen) = server(Kind { shared: true, ..PLAIN }).await;
        let client = client(&url, Protocol::Anthropic, Some(1.8e6));
        client.ahead.no_stock.store(false, Ordering::SeqCst);
        talk(&client, 2, Duration::from_millis(2500)).await;
        assert!(client.ahead.held.lock().unwrap().len() > 1);
        client.ahead.lost();
        client.ahead.let_go(0);
        assert!(client.ahead.held.lock().unwrap().is_empty() && client.ahead.keepers.lock().unwrap().is_empty());
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(client.ahead.lost() > 2_000_000 && client.ahead.lost() == 0);
        assert!(client.ahead.held.lock().unwrap().is_empty(), "one came after");
        assert_eq!(seen.whole.lock().unwrap().len(), 2, "one that nobody finished was acted on");
    }

    #[test]
    fn the_room_for_the_end_is_what_costs_least() {
        assert_eq!(room_for(&[], 4_000_000), 64 * 1024);
        assert!(room_for(&[4_000, 9_000, 3_000], 4_000_000) < 16_000);
        // One in four brings a picture: room for it pays.
        let room = room_for(&[4_000, 9_000, 200_000, 3_000], 4_000_000);
        assert!((200_000..300_000).contains(&room), "{room}");
        // One huge one in many does not.
        let mut many = vec![5_000; 23];
        many.push(3_000_000);
        assert!(room_for(&many, 4_000_000) < 16_000);
    }
}
