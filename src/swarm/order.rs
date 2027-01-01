//! Who goes first at a server that does only so much at once.
//!
//! The pool says how many agents work; this says which of the requests that
//! are out at one server matter most to the person, those of no agent
//! included (a look at a film, a review, the memory in the quiet). A server
//! that runs two answers lets a third stand in line for as long as one of
//! them takes, so the order is made here, before it:
//!
//! - what the person waits for never waits: when all places are taken, the
//!   least of what is out is given up for it;
//! - a helper waits for a place;
//! - what nobody waits for takes one only where one is left over, is given
//!   up for anything else, and is asked again later.
//!
//! Giving up means hanging up, which frees the place at most servers. Some
//! write on for nobody. That shows: the next request begins only when another
//! one ends. There, nothing is begun that may have to be given up while the
//! person is about ([`Inner::keeps`]).
//!
//! A hosted service that runs many at once is left alone.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// What waits for the answer, the least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// Nobody does.
    Quiet,
    Helper,
    /// The main agent, for its next step.
    Step,
    /// Nobody yet: the answer to words that may go on. It takes a free place
    /// only and becomes an [`Need::Answer`] with [`Order::rises`].
    Ahead,
    /// The person asked to be told of something they both watch.
    Look,
    /// The person, for the answer to what they have just said or written.
    Answer,
}

/// How much a server does at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub streams: usize,
    /// One place stays free for the person and for looks.
    pub spare: bool,
}

impl Room {
    pub const MANY: Room = Room { streams: usize::MAX, spare: false };

    /// What helpers and quiet work may fill.
    fn shared(self) -> usize {
        self.streams.saturating_sub(usize::from(self.spare)).max(1)
    }
}

/// A look was given up for a newer one or for the person's answer, or an
/// answer begun ahead for either. It is not asked again: what it was to look
/// at is over.
#[derive(Debug)]
pub struct MadeWay;

impl std::fmt::Display for MadeWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("something more important needed the model")
    }
}

impl std::error::Error for MadeWay {}

/// So soon after one was hung up on, the next takes its place.
const NEXT: Duration = Duration::from_secs(2);
/// A first word later than this has waited for more than the reading of a
/// short prompt.
const LATE: Duration = Duration::from_secs(1);
/// So often in a row it has to look as if the place was kept.
const SURE: u32 = 2;

struct Out {
    ticket: u64,
    need: Need,
    since: Instant,
    /// It took the place of one that was hung up on, at a full server, while
    /// these went on.
    beside: Option<Vec<u64>>,
    /// It is not given up: something of it may be done already, or it was
    /// given up just before.
    firm: bool,
    /// It was told to end.
    given_up: bool,
}

#[derive(Default)]
struct Inner {
    out: Vec<Out>,
    waiting: Vec<(u64, Need)>,
    /// How many places there were when it was last asked.
    streams: usize,
    hung_up: Option<(Instant, Vec<u64>)>,
    kept: u32,
}

impl Inner {
    /// Whether hanging up does not free a place at this server.
    fn keeps(&self) -> bool {
        self.kept >= SURE
    }

    fn busy(&self) -> usize {
        self.out.iter().filter(|o| !o.given_up).count()
    }

    /// The least of what may be given up for `need`, the oldest first.
    fn least(&mut self, need: Need) -> Option<&mut Out> {
        let gives_way = |o: &Out| {
            !o.given_up
                && match (o.need, need) {
                    (Need::Quiet, _) => need > Need::Quiet,
                    // A newer look says more than an older one.
                    (Need::Look | Need::Ahead, Need::Look | Need::Answer) => true,
                    (Need::Helper, Need::Answer) => !o.firm,
                    _ => false,
                }
        };
        // A look is done again in a moment; what a helper wrote is not.
        let cost = |o: &Out| match o.need {
            Need::Quiet => 0,
            Need::Look | Need::Ahead => 1,
            _ => 2,
        };
        self.out.iter_mut().filter(|o| gives_way(o)).min_by_key(|o| (cost(o), o.ticket))
    }

    /// Lets it go out now, or says that it has to wait.
    fn admit(&mut self, ticket: u64, firm: bool, room: Room) -> bool {
        let Some(before) = self.waiting.iter().position(|(t, _)| *t == ticket) else { return false };
        let need = self.waiting[before].1;
        self.streams = room.streams;
        let place = match need {
            Need::Quiet | Need::Ahead if self.keeps() && (need == Need::Ahead || room.spare || !self.out.is_empty()) => false,
            Need::Quiet => self.busy() < room.shared() && before == 0 && !self.waiting.iter().any(|(_, n)| *n > Need::Quiet),
            Need::Helper => self.out.iter().filter(|o| !o.given_up && o.need > Need::Quiet).count() < room.shared() && !self.waiting[..before].iter().any(|(_, n)| *n == Need::Helper),
            Need::Ahead => self.out.iter().filter(|o| !o.given_up && o.need > Need::Quiet).count() < room.streams,
            _ => true,
        };
        if !place {
            return false;
        }
        while self.busy() >= room.streams {
            match self.least(need) {
                Some(out) => out.given_up = true,
                None => break,
            }
        }
        self.waiting.retain(|(t, _)| *t != ticket);
        let beside = self.hung_up.take().filter(|(at, _)| at.elapsed() < NEXT).map(|(_, beside)| beside);
        self.out.push(Out { ticket, need, since: Instant::now(), beside, firm, given_up: false });
        true
    }
}

/// The requests at one server.
pub struct Order {
    inner: Mutex<Inner>,
    news: watch::Sender<u64>,
}

/// A request that is out, until this is dropped.
pub struct Place {
    order: Arc<Order>,
    ticket: u64,
    over: bool,
}

impl Place {
    /// The server is through with it: it was not hung up on.
    pub fn is_over(mut self) {
        self.over = true;
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut inner = self.order.lock();
        inner.out.retain(|o| o.ticket != self.ticket);
        // One that runs beside it tells whether the place is free now.
        if !self.over && !inner.out.is_empty() && inner.out.len() + 1 >= inner.streams {
            inner.hung_up = Some((Instant::now(), inner.out.iter().map(|o| o.ticket).collect()));
        }
        drop(inner);
        self.order.changed();
    }
}

struct Waits<'a>(&'a Order, u64);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        let before = inner.waiting.len();
        inner.waiting.retain(|(t, _)| *t != self.1);
        let gone = inner.waiting.len() != before;
        drop(inner);
        if gone {
            self.0.changed();
        }
    }
}

/// For a request whose end its sender wants to hear of.
pub fn ticket() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

impl Order {
    fn new() -> Arc<Order> {
        Arc::new(Order { inner: Mutex::default(), news: watch::channel(0).0 })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn changed(&self) {
        self.news.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Until it may go out. `room` is asked again each time: it changes when
    /// the server is measured or somebody begins to talk.
    pub async fn enter(self: &Arc<Self>, ticket: u64, need: Need, firm: bool, room: impl Fn() -> Room) -> Place {
        let mut news = self.news.subscribe();
        let _waits = Waits(self, ticket);
        self.lock().waiting.push((ticket, need));
        loop {
            news.borrow_and_update();
            if self.lock().admit(ticket, firm, room()) {
                self.changed();
                return Place { order: self.clone(), ticket, over: false };
            }
            let _ = news.changed().await;
        }
    }

    /// Whether one more goes out without another making way or standing in
    /// line.
    pub fn has_place(&self, room: Room) -> bool {
        self.lock().busy() < room.streams
    }

    /// Its first word is here.
    pub fn speaks(&self, ticket: u64) {
        let mut inner = self.lock();
        let Some(out) = inner.out.iter_mut().find(|o| o.ticket == ticket) else { return };
        let (Some(beside), late) = (out.beside.take(), out.since.elapsed() >= LATE) else { return };
        if beside.iter().all(|t| inner.out.iter().any(|o| o.ticket == *t)) {
            // They still run: it stands where the other one stood.
            inner.kept = 0;
        } else if late {
            inner.kept += 1;
        }
    }

    /// Something of it may be done already: it is let finish.
    pub fn holds(&self, ticket: u64) {
        if let Some(out) = self.lock().out.iter_mut().find(|o| o.ticket == ticket) {
            out.firm = true;
        }
    }

    /// It is wanted for more than it was sent for. False when it is not out
    /// and does not wait: it is through, or was given up.
    pub fn rises(&self, ticket: u64, need: Need) -> bool {
        let mut inner = self.lock();
        if let Some(out) = inner.out.iter_mut().find(|o| o.ticket == ticket) {
            out.need = need;
            return !out.given_up;
        }
        let Some(waits) = inner.waiting.iter_mut().find(|(t, _)| *t == ticket) else { return false };
        waits.1 = need;
        drop(inner);
        self.changed();
        true
    }

    /// Until it has to make way.
    pub async fn given_up(&self, ticket: u64) {
        let _ = self.news.subscribe().wait_for(|_| self.lock().out.iter().any(|o| o.ticket == ticket && o.given_up)).await;
    }
}

/// The one of the server at `base_url`, for every client of this program.
pub fn at(base_url: &str) -> Arc<Order> {
    static ALL: OnceLock<Mutex<HashMap<String, Arc<Order>>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Mutex::default).lock().unwrap_or_else(|p| p.into_inner());
    all.entry(base_url.trim_end_matches('/').to_string()).or_insert_with(Order::new).clone()
}

static SPARE: AtomicUsize = AtomicUsize::new(0);

/// While it is held, one place stays free for what the person says and for
/// looks: in voice mode, and while something is watched together.
pub struct Spare(());

pub fn spare() -> Spare {
    SPARE.fetch_add(1, Ordering::SeqCst);
    Spare(())
}

impl Drop for Spare {
    fn drop(&mut self) {
        SPARE.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(super) fn is_spare() -> bool {
    SPARE.load(Ordering::SeqCst) > 0
}

/// What giving way has cost since the program began.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    /// Replies of helpers that ended early, and the characters that had been
    /// written of them, which are handed back to the helper.
    pub replies: usize,
    pub characters: usize,
}

static COST: Mutex<Cost> = Mutex::new(Cost { replies: 0, characters: 0 });

pub fn note_broken_off(characters: usize) {
    let mut cost = COST.lock().unwrap_or_else(|p| p.into_inner());
    cost.replies += 1;
    cost.characters += characters;
}

pub fn cost() -> Cost {
    *COST.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod felt;

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt as _;

    const TWO: Room = Room { streams: 2, spare: false };
    const TALKING: Room = Room { streams: 2, spare: true };

    /// Its place, if it may go out at once.
    fn now(order: &Arc<Order>, need: Need, room: Room) -> Option<Place> {
        order.enter(ticket(), need, false, || room).now_or_never()
    }

    fn ends(order: &Order, place: &Place) -> bool {
        order.given_up(place.ticket).now_or_never().is_some()
    }

    #[test]
    fn quiet_work_takes_what_is_left_over_and_gives_way_to_all() {
        for need in [Need::Helper, Need::Step, Need::Look, Need::Answer] {
            let order = Order::new();
            let _step = now(&order, Need::Step, TWO).unwrap();
            let quiet = now(&order, Need::Quiet, TWO).unwrap();
            assert!(now(&order, Need::Quiet, TWO).is_none() && !ends(&order, &quiet));
            let _other = now(&order, need, TWO).unwrap();
            assert!(ends(&order, &quiet), "{need:?}");
        }
        // A free place is enough.
        let order = Order::new();
        let quiet = now(&order, Need::Quiet, TWO).unwrap();
        let _answer = now(&order, Need::Answer, TWO).unwrap();
        assert!(!ends(&order, &quiet));
    }

    #[test]
    fn a_helper_gives_way_to_the_persons_words_only_and_not_once_it_has_acted() {
        let order = Order::new();
        let helper = now(&order, Need::Helper, TWO).unwrap();
        let _step = now(&order, Need::Step, TWO).unwrap();
        let look = now(&order, Need::Look, TWO).unwrap();
        assert!(!ends(&order, &helper) && !ends(&order, &look));
        // A look goes before a helper does.
        let _answer = now(&order, Need::Answer, Room { streams: 3, spare: false }).unwrap();
        assert!(ends(&order, &look) && !ends(&order, &helper));
        let _second = now(&order, Need::Answer, Room { streams: 3, spare: false }).unwrap();
        assert!(ends(&order, &helper));

        let order = Order::new();
        let helper = now(&order, Need::Helper, TWO).unwrap();
        order.holds(helper.ticket);
        let _step = now(&order, Need::Step, TWO).unwrap();
        let _answer = now(&order, Need::Answer, TWO).unwrap();
        assert!(!ends(&order, &helper));
    }

    #[test]
    fn an_answer_begun_ahead_takes_a_free_place_only_until_it_is_wanted() {
        // The place that is kept for the person is there for it.
        let order = Order::new();
        let helper = now(&order, Need::Helper, TALKING).unwrap();
        let ahead = now(&order, Need::Ahead, TALKING).unwrap();
        assert!(!ends(&order, &helper) && !ends(&order, &ahead));
        // The person's words were others in the end.
        let _answer = now(&order, Need::Answer, TALKING).unwrap();
        assert!(ends(&order, &ahead) && !ends(&order, &helper));
        assert!(!order.rises(ahead.ticket, Need::Answer), "it is given up already");

        // Taken up, it gives way to nothing any more.
        let order = Order::new();
        let _helper = now(&order, Need::Helper, TALKING).unwrap();
        let ahead = now(&order, Need::Ahead, TALKING).unwrap();
        assert!(order.rises(ahead.ticket, Need::Answer));
        let _look = now(&order, Need::Look, TALKING).unwrap();
        assert!(!ends(&order, &ahead));

        // With no place free it waits, and takes nobody's until it is wanted.
        let order = Order::new();
        let helper = now(&order, Need::Helper, TWO).unwrap();
        let _step = now(&order, Need::Step, TWO).unwrap();
        let ticket = ticket();
        let mut waits = Box::pin(order.enter(ticket, Need::Ahead, false, || TWO));
        assert!((&mut waits).now_or_never().is_none() && !ends(&order, &helper));
        assert!(order.rises(ticket, Need::Answer));
        let ahead = waits.now_or_never().unwrap();
        assert!(ends(&order, &helper));
        // Once it is through there is nothing left to raise.
        drop(ahead);
        assert!(!order.rises(ticket, Need::Answer));
    }

    #[test]
    fn a_server_that_writes_on_for_nobody_is_noticed() {
        let order = Order::new();
        // Hung up on beside one that goes on; the next one's first word comes
        // `late`, and before the other one's end or after it.
        let hangs_up = |after_the_other: bool| {
            let step = now(&order, Need::Step, TWO).unwrap();
            drop(now(&order, Need::Look, TWO).unwrap());
            let answer = now(&order, Need::Answer, TWO).unwrap();
            if after_the_other {
                step.is_over();
                order.lock().out.iter_mut().for_each(|o| o.since -= LATE);
                order.speaks(answer.ticket);
            } else {
                order.speaks(answer.ticket);
                step.is_over();
            }
            answer.is_over();
        };
        hangs_up(true);
        hangs_up(false);
        hangs_up(true);
        assert!(!order.lock().keeps(), "once may be chance");
        hangs_up(true);
        assert!(order.lock().keeps());
        // Nothing is begun there that may have to make way.
        assert!(now(&order, Need::Ahead, TALKING).is_none() && now(&order, Need::Quiet, TALKING).is_none());
        let step = now(&order, Need::Step, TWO).unwrap();
        assert!(now(&order, Need::Quiet, TWO).is_none());
        step.is_over();
        now(&order, Need::Quiet, TWO).unwrap().is_over();
        // Another server behind the same address.
        hangs_up(false);
        assert!(now(&order, Need::Ahead, TALKING).is_some());
    }

    #[test]
    fn a_newer_look_takes_the_place_of_an_older_one() {
        let order = Order::new();
        let _step = now(&order, Need::Step, TWO).unwrap();
        let old = now(&order, Need::Look, TWO).unwrap();
        let new = now(&order, Need::Look, TWO).unwrap();
        assert!(ends(&order, &old) && !ends(&order, &new));
    }

    #[test]
    fn while_they_talk_one_place_stays_free() {
        let order = Order::new();
        let step = now(&order, Need::Step, TALKING).unwrap();
        assert!(now(&order, Need::Helper, TALKING).is_none() && now(&order, Need::Quiet, TALKING).is_none());
        drop(step);
        // In the place the main agent leaves they still work.
        let helper = now(&order, Need::Helper, TALKING).unwrap();
        assert!(now(&order, Need::Helper, TALKING).is_none());
        let _answer = now(&order, Need::Answer, TALKING).unwrap();
        assert!(!ends(&order, &helper));
        // A server with one place has none to spare.
        assert!(now(&Order::new(), Need::Helper, Room { streams: 1, spare: true }).is_some());
    }

    #[tokio::test]
    async fn who_waits_goes_in_turn_and_who_leaves_is_forgotten() {
        let order = Order::new();
        let one = Room { streams: 1, spare: false };
        let first = now(&order, Need::Helper, one).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let waits = |name: &'static str, need: Need| {
            let (order, tx) = (order.clone(), tx.clone());
            tokio::spawn(async move {
                let place = order.enter(ticket(), need, false, || one).await;
                let _ = tx.send(name);
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                drop(place);
            })
        };
        let quiet = waits("quiet", Need::Quiet);
        tokio::task::yield_now().await;
        let gone = waits("gone", Need::Helper);
        tokio::task::yield_now().await;
        let second = waits("second", Need::Helper);
        tokio::task::yield_now().await;
        assert_eq!(order.lock().waiting.len(), 3);
        gone.abort();
        let _ = gone.await;
        drop(first);
        second.await.unwrap();
        quiet.await.unwrap();
        assert_eq!((rx.recv().await, rx.recv().await), (Some("second"), Some("quiet")));
        assert!(order.lock().waiting.is_empty() && order.lock().out.is_empty());
    }
}
