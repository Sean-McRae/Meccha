//! One thread per desktop does everything on it, one call after another:
//! two hands on one mouse would undo each other, and what the systems hand
//! out (COM objects, connections) belongs to the thread that asked.

use crate::hands::{Ask, Hands, Press, Reply, Shared, Watch};
use crate::{Backend, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, sync_channel, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Mutex;
use std::time::Duration;

type Job = Box<dyn FnOnce(&mut Hands) + Send>;

static OPEN: Mutex<Option<HashMap<Backend, Sender<Job>>>> = Mutex::new(None);

/// The thread of this desktop, started when there is none.
fn worker(backend: &Backend) -> Result<Sender<Job>> {
    let mut open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    let open = open.get_or_insert_with(HashMap::new);
    if let Some(tx) = open.get(backend) {
        // An empty job tells whether it still lives.
        if tx.send(Box::new(|_| {})).is_ok() {
            return Ok(tx.clone());
        }
    }
    let (tx, rx) = channel::<Job>();
    let (ready, is_ready) = sync_channel(1);
    let which = backend.clone();
    std::thread::Builder::new()
        .name("desk".into())
        .spawn(move || {
            let mut hands = match crate::open(&which) {
                Ok(d) => watched(Hands::new(d), &which),
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let _ = ready.send(Ok(()));
            let mut nap = None;
            loop {
                // Between calls it hears the stop keys, tidies up, and follows
                // an order: then every millisecond counts, and waiting for a
                // call takes some systems longer than sleeping.
                let job = match nap {
                    None => rx.recv().map_err(RecvTimeoutError::from),
                    Some(n) if n > Duration::from_millis(20) => rx.recv_timeout(n),
                    Some(n) => rx.try_recv().map_err(|e| match e {
                        TryRecvError::Empty => {
                            std::thread::sleep(n);
                            RecvTimeoutError::Timeout
                        }
                        TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
                    }),
                };
                let done = catch_unwind(AssertUnwindSafe(|| match job {
                    Ok(job) => {
                        job(&mut hands);
                        Some(Some(Duration::ZERO))
                    }
                    Err(RecvTimeoutError::Timeout) => Some(hands.tick()),
                    Err(RecvTimeoutError::Disconnected) => None,
                }));
                match done {
                    Ok(Some(n)) => nap = n,
                    Ok(None) => break,
                    Err(_) => {
                        hands.drop_all();
                        nap = Some(Duration::from_millis(80));
                    }
                }
            }
            hands.desk().release();
        })
        .map_err(|e| format!("could not start the desktop's thread: {e}"))?;
    is_ready.recv().map_err(|_| "the desktop could not be opened".to_string())??;
    open.insert(backend.clone(), tx.clone());
    Ok(tx)
}

/// With an eye that watches the whole desktop between the calls: on a
/// connection of its own where a second one costs little.
fn watched(hands: Hands, which: &Backend) -> Hands {
    // To measure what the eye costs the hands.
    if std::env::var_os("MECCHA_DESK_TEST_BLIND").is_some() {
        return hands;
    }
    match which {
        Backend::Wayland => hands.unwatched("Wayland shows no program what others do, so what happens elsewhere is only seen with screenshot or state"),
        Backend::Windows if !cfg!(windows) || std::env::var_os("MECCHA_DESK_HELPER").is_some() => hands.watching(None),
        Backend::Own(_) if cfg!(windows) => hands.watching(None),
        _ => {
            let which = which.clone();
            hands.watching(Some(Box::new(move || crate::open(&which))))
        }
    }
}

/// Do a call; blocks until it is done.
pub fn run(backend: &Backend, ask: Ask, mut watch: Box<dyn Watch + Send>) -> Result<Reply> {
    let (tx, rx) = sync_channel(1);
    worker(backend)?
        .send(Box::new(move |hands| {
            let _ = tx.send(hands.run(&ask, watch.as_mut()));
        }))
        .map_err(|_| "the desktop is gone".to_string())?;
    rx.recv().map_err(|_| "something went wrong inside while acting; every key and button was let go. Look with state before going on".to_string())
}

/// The programs a call acts in, `None` for one that is not known, and what it
/// presses there. When the desktop does not answer at once nothing is known.
pub fn placed(backend: &Backend, session: &str, input: &Value, shared: Shared) -> (Vec<Option<String>>, Vec<Press>) {
    let (tx, rx) = sync_channel(1);
    let (session, input) = (session.to_string(), input.clone());
    let sent = worker(backend).map(|w| {
        w.send(Box::new(move |hands| {
            let _ = tx.send((hands.programs(&session, &input, shared), hands.presses(&session, &input)));
        }))
    });
    match sent {
        Ok(Ok(())) => rx.recv_timeout(Duration::from_secs(3)).unwrap_or_else(|_| (vec![None], Vec::new())),
        _ => (vec![None], Vec::new()),
    }
}

/// Bring a window forward for a click of the person (see
/// [`Hands::come_forward`]), on whichever desktop has it; blocks until it is
/// done.
pub fn come_forward(window: u64) -> Result<()> {
    let all: Vec<_> = OPEN.lock().unwrap_or_else(|p| p.into_inner()).iter().flatten().filter(|(b, _)| !matches!(b, Backend::Own(_))).map(|(_, tx)| tx.clone()).collect();
    let mut why = "This window is no longer there.".to_string();
    for desk in all {
        let (tx, rx) = sync_channel(1);
        let _ = desk.send(Box::new(move |hands| {
            let _ = tx.send(hands.come_forward(window));
        }));
        match rx.recv() {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(e)) => why = e,
            Err(_) => {}
        }
    }
    Err(why)
}

/// The open windows; none when the desktop does not answer at once.
pub fn windows(backend: &Backend) -> Vec<crate::Window> {
    let (tx, rx) = sync_channel(1);
    let sent = worker(backend).map(|w| {
        w.send(Box::new(move |hands| {
            let _ = tx.send(hands.desk().windows().unwrap_or_default());
        }))
    });
    match sent {
        Ok(Ok(())) => rx.recv_timeout(Duration::from_secs(3)).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// For how long the person has not touched the mouse and the keyboard of the
/// desktop this program is on, without what Meccha did with them. None when
/// it does not work there, or does not answer at once.
pub fn untouched() -> Option<Duration> {
    let here = |b: &Backend| match b {
        Backend::X11(display) => std::env::var("DISPLAY").is_ok_and(|d| d == *display),
        Backend::Windows => cfg!(windows),
        Backend::MacOs => true,
        _ => false,
    };
    let desk = OPEN.lock().unwrap_or_else(|p| p.into_inner()).iter().flatten().find(|(b, _)| here(b)).map(|(_, tx)| tx.clone())?;
    let (tx, rx) = sync_channel(1);
    desk.send(Box::new(move |hands| {
        let _ = tx.send(hands.untouched());
    }))
    .ok()?;
    rx.recv_timeout(Duration::from_millis(200)).ok().flatten()
}

/// Let go of everything on this one desktop and leave it.
pub(crate) fn end(backend: &Backend) {
    let desk = OPEN.lock().unwrap_or_else(|p| p.into_inner()).as_mut().and_then(|all| all.remove(backend));
    let Some(desk) = desk else { return };
    let (done, is_done) = sync_channel(1);
    let _ = desk.send(Box::new(move |hands| {
        hands.drop_all();
        let _ = done.send(());
    }));
    let _ = is_done.recv_timeout(Duration::from_secs(2));
}

/// Let go of everything and close every desktop: Meccha ends.
pub fn close() {
    let all = OPEN.lock().unwrap_or_else(|p| p.into_inner()).take();
    for tx in all.into_iter().flatten().map(|(_, tx)| tx) {
        let (done, is_done) = sync_channel(1);
        let _ = tx.send(Box::new(move |hands| {
            hands.drop_all();
            let _ = done.send(());
        }));
        let _ = is_done.recv_timeout(Duration::from_millis(500));
    }
}

/// Forget what a session that ended knew of the desktops.
pub fn forget(session: &str) {
    let open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    for tx in open.iter().flatten().map(|(_, tx)| tx) {
        let session = session.to_string();
        let _ = tx.send(Box::new(move |hands| hands.forget(&session)));
    }
}

/// The turn of this session was broken off: an order of its own ends now.
pub fn let_go(session: &str) {
    let open = OPEN.lock().unwrap_or_else(|p| p.into_inner());
    for tx in open.iter().flatten().map(|(_, tx)| tx) {
        let session = session.to_string();
        let _ = tx.send(Box::new(move |hands| {
            hands.let_go(&session, "the person stopped you");
            hands.put_down(&session, "the person stopped you");
            hands.close_eye(&session);
        }));
    }
}
