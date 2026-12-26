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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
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
}

/// Unfinished requests to the servers in use, shared by every copy of a
/// client.
#[derive(Default)]
pub struct Aheads {
    held: Mutex<Vec<Held>>,
    ways: Mutex<HashMap<String, Ways>>,
    lanes: Mutex<HashMap<String, Arc<Lane>>>,
    next: AtomicU64,
    /// The pace the line is taken to have where nothing measures it.
    #[cfg(test)]
    pub pace: Mutex<Option<f64>>,
}

struct Held {
    id: u64,
    /// The conversation it belongs to.
    talk: u64,
    url: String,
    start: Bytes,
    go: oneshot::Sender<Go>,
    gone: Arc<AtomicUsize>,
    moved: Moved,
    due: Arc<Mutex<Option<Due>>>,
    /// Ends the upload when it is dropped.
    task: Task,
}

/// When the last of a request went out.
type Moved = Arc<Mutex<Option<std::time::Instant>>>;

struct Task(tokio::task::JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Go {
    end: Bytes,
    answer: oneshot::Sender<Option<reqwest::Result<reqwest::Response>>>,
}

/// Lets go of an unfinished request that nobody will finish: a reply without
/// a call ends the turn, a broken one is asked for again.
pub struct Hold {
    aheads: Arc<Aheads>,
    id: u64,
    pub keep: bool,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if !self.keep {
            self.aheads.held.lock().unwrap().retain(|h| h.id != self.id);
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

    /// Send `start` to `url` at `pace` bytes a second, for the request that
    /// will begin with it. `None` where that is not worth it.
    /// `measured` hears how many bytes a second went.
    pub fn begin(self: &Arc<Self>, client: &reqwest::Client, talk: u64, url: &str, headers: reqwest::header::HeaderMap, start: Vec<u8>, mut ends: Vec<usize>, pace: f64, measured: Arc<dyn Fn(f64) + Send + Sync>) -> Option<Hold> {
        if (start.len() as f64) < pace * WORTH {
            return None;
        }
        let length = {
            let mut ways = self.ways.lock().unwrap();
            let ways = ways.entry(url.to_string()).or_default();
            if ways.in_the_way >= 2 {
                return None;
            }
            ends.extend(&ways.ends);
            ways.length
        };
        let room = length.then(|| room_for(&ends, start.len()));
        let start = Bytes::from(start);
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (gone, moved) = (Arc::new(AtomicUsize::new(0)), Moved::default());
        let (lane, due) = (self.lane(url), Arc::default());
        let (go, come) = oneshot::channel();
        let upload = Upload { aheads: self.clone(), client: client.clone(), url: url.to_string(), headers, start: start.clone(), ends, room, gone: gone.clone(), moved: moved.clone(), lane, due: Arc::clone(&due), measured };
        let task = tokio::spawn(upload.run(come));
        self.held.lock().unwrap().push(Held { id, talk, url: url.to_string(), start, go, gone, moved, due, task: Task(task) });
        Some(Hold { aheads: self.clone(), id, keep: false })
    }

    /// The unfinished request that `whole` finishes, told to do so. Any other
    /// of the same conversation is of no use any more.
    pub fn take(&self, talk: Option<u64>, url: &str, whole: &Bytes) -> Option<Taken> {
        let held = {
            let mut held = self.held.lock().unwrap();
            held.retain(|h| !h.task.0.is_finished());
            let fits = |h: &Held| h.url == url && whole.len() > h.start.len() && whole[h.start.len()] == b',' && whole.starts_with(&h.start);
            let best = (0..held.len()).filter(|i| fits(&held[*i])).max_by_key(|i| held[*i].start.len()).map(|i| held.swap_remove(i));
            held.retain(|h| Some(h.talk) != talk);
            best?
        };
        let end = whole.slice(held.start.len()..);
        {
            let mut ways = self.ways.lock().unwrap();
            let ends = &mut ways.entry(url.to_string()).or_default().ends;
            if ends.len() == ENDS {
                ends.pop_front();
            }
            ends.push_back(end.len());
        }
        let (answer, heard) = oneshot::channel();
        let early = held.gone.load(Ordering::SeqCst).min(held.start.len());
        // Now it is due itself, and whatever kept it waiting does no more.
        *held.due.lock().unwrap() = Some(self.due(url));
        self.lane(url).wake();
        held.go.send(Go { end, answer }).ok()?;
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
    start: Bytes,
    /// How long such ends were.
    ends: Vec<usize>,
    /// Bytes left for the end where the length is told first.
    room: Option<usize>,
    gone: Arc<AtomicUsize>,
    moved: Moved,
    lane: Arc<Lane>,
    due: Arc<Mutex<Option<Due>>>,
    measured: Arc<dyn Fn(f64) + Send + Sync>,
}

impl Upload {
    async fn run(mut self, mut come: oneshot::Receiver<Go>) {
        let until = tokio::time::Instant::now() + LONGEST;
        for _ in 0..TRIES {
            let began = std::time::Instant::now();
            let (finish, end) = oneshot::channel();
            self.gone.store(0, Ordering::SeqCst);
            let body = Waiting {
                left: self.start.clone(),
                end: Some(end),
                sign: Box::pin(tokio::time::sleep(SIGN_OF_LIFE)),
                spaces: 0,
                total: self.room.map(|room| self.start.len() + room),
                gone: self.gone.clone(),
                moved: self.moved.clone(),
                lane: self.lane.clone(),
                due: self.due.clone(),
                waited: false,
                from: None,
                measured: self.measured.clone(),
            };
            let request = self.client.post(&self.url).headers(self.headers.clone()).body(reqwest::Body::wrap(body)).send();
            tokio::pin!(request);
            let go = tokio::select! {
                biased;
                go = &mut come => go,
                over = &mut request => {
                    match over {
                        // The server gives a request only so long.
                        Err(_) if self.gone.load(Ordering::SeqCst) >= self.start.len() && began.elapsed() >= SOON => {}
                        // It answers or hangs up before it has the whole:
                        // that is a no.
                        _ if self.room.is_none() => self.wants_length(),
                        _ => return,
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(until) => return,
            };
            let Ok(Go { end, answer }) = go else { return };
            if self.room.is_some_and(|room| end.len() + SPACES > room) {
                return;
            }
            let _ = finish.send(end);
            let answered = request.await;
            let no = answered.as_ref().map_or(true, |r| matches!(r.status().as_u16(), 400 | 408 | 411 | 413 | 422 | 501));
            if no && self.room.is_none() && answered.is_ok() {
                self.wants_length();
            }
            let _ = answer.send((!no).then_some(answered));
            return;
        }
    }

    fn wants_length(&mut self) {
        let mut ways = self.aheads.ways.lock().unwrap();
        ways.entry(self.url.clone()).or_default().length = true;
        self.room = Some(room_for(&self.ends, self.start.len()));
    }
}

/// A body whose end comes later.
struct Waiting {
    left: Bytes,
    /// `None` once it is there.
    end: Option<oneshot::Receiver<Bytes>>,
    sign: Pin<Box<tokio::time::Sleep>>,
    spaces: usize,
    /// The length the server was told; what is over at the end is spaces.
    total: Option<usize>,
    gone: Arc<AtomicUsize>,
    moved: Moved,
    lane: Arc<Lane>,
    /// Held from when this one is due until all of it has gone.
    due: Arc<Mutex<Option<Due>>>,
    /// It gave way once: how fast it went says nothing about the line.
    waited: bool,
    /// When the buffers were full, and how much had gone by then.
    from: Option<(std::time::Instant, usize)>,
    measured: Arc<dyn Fn(f64) + Send + Sync>,
}

impl Waiting {
    fn over(&self) -> usize {
        self.total.map_or(0, |total| total.saturating_sub(self.gone.load(Ordering::SeqCst)))
    }

    fn goes(&self, piece: Bytes) -> Poll<Option<Result<http_body::Frame<Bytes>, std::io::Error>>> {
        self.gone.fetch_add(piece.len(), Ordering::SeqCst);
        *self.moved.lock().unwrap() = Some(std::time::Instant::now());
        if self.left.is_empty() && self.end.is_none() && self.over() == 0 {
            self.due.lock().unwrap().take();
        }
        Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }
}

impl http_body::Body for Waiting {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        static SPACE: [u8; PIECE] = [b' '; PIECE];
        loop {
            if !self.left.is_empty() {
                let mine = self.due.lock().unwrap().is_some();
                if !mine && self.lane.taken(cx) {
                    self.waited = true;
                    if self.sign.as_mut().poll(cx).is_pending() {
                        return Poll::Pending;
                    }
                    self.sign.as_mut().reset(tokio::time::Instant::now() + SIGN_OF_LIFE);
                }
                let take = self.left.len().min(PIECE);
                let piece = self.left.split_to(take);
                let gone = self.gone.load(Ordering::SeqCst);
                match self.from {
                    _ if self.waited => {}
                    None if gone >= BUFFERED && self.end.is_some() => self.from = Some((std::time::Instant::now(), gone)),
                    Some((since, before)) if self.left.is_empty() && self.end.is_some() && gone - before >= BUFFERED => {
                        (self.measured)((gone - before) as f64 / since.elapsed().as_secs_f64().max(0.001));
                    }
                    _ => {}
                }
                return self.goes(piece);
            }
            let Some(end) = &mut self.end else {
                return match self.over() {
                    0 => Poll::Ready(None),
                    over => self.goes(Bytes::from_static(&SPACE[..over.min(PIECE)])),
                };
            };
            match Pin::new(end).poll(cx) {
                Poll::Ready(Ok(end)) => {
                    self.left = end;
                    self.end = None;
                }
                Poll::Ready(Err(_)) => return Poll::Ready(Some(Err(std::io::Error::other("nobody finishes it")))),
                Poll::Pending => {
                    if self.sign.as_mut().poll(cx).is_pending() {
                        return Poll::Pending;
                    }
                    self.sign.as_mut().reset(tokio::time::Instant::now() + SIGN_OF_LIFE);
                    if self.spaces < SPACES {
                        self.spaces += 1;
                        return self.goes(Bytes::from_static(b" "));
                    }
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left.is_empty() && self.end.is_none() && self.over() == 0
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
    use std::time::Instant;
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
    }

    const PLAIN: Kind = Kind { rate: 2_000_000, chunks: true, deadline: Duration::from_secs(60), single: false, thinks: Duration::ZERO, lasting: false, follows: false };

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
        let (seen, turn) = (Seen::default(), Arc::new(tokio::sync::Mutex::new(())));
        let to = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                to.brought.lock().unwrap().push(0);
                let number = to.opened.fetch_add(1, Ordering::SeqCst);
                let (seen, turn) = (to.clone(), turn.clone());
                tokio::spawn(async move {
                    let _turn = if kind.single { Some(turn.lock().await) } else { None };
                    while one(&mut stream, kind, &seen, number).await.is_some() && kind.lasting {}
                    let _ = stream.shutdown().await;
                });
            }
        });
        (url, seen)
    }

    /// Reads one request and answers it with a call, or with a text when
    /// asked for nothing else.
    async fn one(stream: &mut tokio::net::TcpStream, kind: Kind, seen: &Seen, number: usize) -> Option<()> {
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
        seen.whole.lock().unwrap().push((body, length.is_some()));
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
            tokio::time::sleep(Duration::from_millis(1200)).await;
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
        let known = client.ahead.held.lock().unwrap().last().expect("none had set out early").start.len();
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
        let (_finish, end) = oneshot::channel();
        let due = Arc::new(Mutex::new(None));
        let mut body = Box::pin(Waiting {
            left: Bytes::from(vec![b'x'; 10 * PIECE]),
            end: Some(end),
            sign: Box::pin(tokio::time::sleep(SIGN_OF_LIFE)),
            spaces: 0,
            total: None,
            gone: Arc::default(),
            moved: Moved::default(),
            lane: aheads.lane("a"),
            due: due.clone(),
            waited: false,
            from: None,
            measured: Arc::new(|_| {}),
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
        assert_eq!((seen.whole.lock().unwrap().len(), seen.opened.load(Ordering::SeqCst)), (2, 3), "given up while it was still being sent");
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
