//! macOS: a tap on what processes play (Core Audio, macOS 14.2 and later). A
//! tap gives its sound through a device that belongs to Meccha alone; into
//! that device goes the tap and nothing else, no microphone and no other
//! device, not even the loudspeaker: one with a microphone in it would bring
//! that along.
//!
//! macOS asks the person once whether Meccha (or the terminal it runs in) may
//! record the system's sound. Where that was refused it says nothing and
//! gives silence.

use crate::mix::Mixer;
use crate::steps::step;
use crate::who::{heads, means, under, Process};
use crate::{Doubt, Played, Result, Running, Target};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_void, CString};
use std::ptr::null;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

type Ptr = *const c_void;
type Status = i32;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

/// The head of an `AudioBufferList`; more buffers may follow the first.
#[repr(C)]
struct Buffers {
    count: u32,
    first: Buffer,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *const f32,
}

type Callback = unsafe extern "C" fn(u32, Ptr, *const Buffers, Ptr, *mut Buffers, Ptr, *mut c_void) -> Status;

type Changed = unsafe extern "C" fn(u32, u32, *const Address, *mut c_void) -> Status;

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: Ptr, size: *mut u32) -> Status;
    fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: Ptr, size: *mut u32, data: *mut c_void) -> Status;
    fn AudioObjectAddPropertyListener(object: u32, address: *const Address, call: Changed, user: *mut c_void) -> Status;
    fn AudioObjectRemovePropertyListener(object: u32, address: *const Address, call: Changed, user: *mut c_void) -> Status;
    fn AudioHardwareCreateAggregateDevice(what: Ptr, device: *mut u32) -> Status;
    fn AudioHardwareDestroyAggregateDevice(device: u32) -> Status;
    fn AudioDeviceCreateIOProcID(device: u32, call: Callback, user: *mut c_void, id: *mut Ptr) -> Status;
    fn AudioDeviceDestroyIOProcID(device: u32, id: Ptr) -> Status;
    fn AudioDeviceStart(device: u32, id: Ptr) -> Status;
    fn AudioDeviceStop(device: u32, id: Ptr) -> Status;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ptr;
    static kCFBooleanFalse: Ptr;
    static kCFTypeArrayCallBacks: c_void;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(p: Ptr);
    fn CFRetain(p: Ptr) -> Ptr;
    fn CFStringCreateWithBytes(a: Ptr, b: *const u8, n: isize, encoding: u32, external: u8) -> Ptr;
    fn CFStringGetCString(p: Ptr, b: *mut c_char, n: isize, encoding: u32) -> u8;
    fn CFNumberCreate(a: Ptr, kind: isize, v: Ptr) -> Ptr;
    fn CFArrayCreate(a: Ptr, v: *const Ptr, n: isize, calls: Ptr) -> Ptr;
    fn CFDictionaryCreate(a: Ptr, keys: *const Ptr, values: *const Ptr, n: isize, key_calls: Ptr, value_calls: Ptr) -> Ptr;
}

// CATapDescription is a class of Objective-C.
#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Ptr;
    fn sel_registerName(name: *const c_char) -> Ptr;
    fn objc_msgSend();
}

extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    fn proc_listallpids(buffer: *mut c_void, size: i32) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
}

const SYSTEM: u32 = 1;
const UTF8: u32 = 0x0800_0100;
const INT: isize = 9;
/// How long a read waits for the next sound, and how often it looks for
/// programs that are new.
const MOMENT: Duration = Duration::from_millis(30);
const LOOK: Duration = Duration::from_secs(1);
/// A tap gives silence too, a hundred times a second: one that gives nothing
/// for so long has died and is made again.
const STILL: Duration = Duration::from_millis(700);
/// The tap on everything, beside the numbers of the processes.
const ALL: u32 = 0;
/// No sound: a program has begun or ended to use sound.
const NEWS: u32 = u32::MAX;
/// The tap on programs that are not there yet.
const EARLY: u32 = u32::MAX - 1;
/// The list of the processes that use sound.
const PLAYERS: Address = Address { selector: code(b"prs#"), scope: code(b"glob"), element: 0 };

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

/// Something of CoreFoundation's or an object, counted.
struct Cf(Ptr);

impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: it was given to us to keep.
            unsafe { CFRelease(self.0) }
        }
    }
}

impl Cf {
    fn string(s: &str) -> Cf {
        // SAFETY: the bytes are copied.
        Cf(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, UTF8, 0) })
    }

    fn number(n: u32) -> Cf {
        let n = n as i32;
        // SAFETY: the number is copied.
        Cf(unsafe { CFNumberCreate(null(), INT, (&raw const n).cast()) })
    }

    fn truth(b: bool) -> Cf {
        // SAFETY: a constant, counted once more for this.
        Cf(unsafe { CFRetain(if b { kCFBooleanTrue } else { kCFBooleanFalse }) })
    }

    fn array(all: &[Cf]) -> Cf {
        let p: Vec<Ptr> = all.iter().map(|c| c.0).collect();
        // SAFETY: the pointers are live and are counted by the array.
        Cf(unsafe { CFArrayCreate(null(), p.as_ptr(), p.len() as isize, &raw const kCFTypeArrayCallBacks) })
    }

    fn dictionary(all: &[(&str, Cf)]) -> Cf {
        let names: Vec<Cf> = all.iter().map(|(k, _)| Cf::string(k)).collect();
        let (k, v): (Vec<Ptr>, Vec<Ptr>) = names.iter().zip(all).map(|(k, (_, v))| (k.0, v.0)).unzip();
        // SAFETY: as for arrays.
        Cf(unsafe { CFDictionaryCreate(null(), k.as_ptr(), v.as_ptr(), k.len() as isize, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks) })
    }

    fn text(&self) -> Option<String> {
        let mut text = [0u8; 1024];
        // SAFETY: the buffer's true size is passed.
        let ok = !self.0.is_null() && unsafe { CFStringGetCString(self.0, text.as_mut_ptr().cast(), text.len() as isize, UTF8) } != 0;
        let end = text.iter().position(|b| *b == 0)?;
        ok.then(|| String::from_utf8_lossy(&text[..end]).into_owned())
    }
}

fn property(object: u32, name: &[u8; 4]) -> Option<Vec<u8>> {
    let address = Address { selector: code(name), scope: code(b"glob"), element: 0 };
    let mut size = 0;
    // SAFETY: the second call writes at most `size` bytes into a buffer of
    // that size.
    unsafe {
        if AudioObjectGetPropertyDataSize(object, &address, 0, null(), &mut size) != 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        if AudioObjectGetPropertyData(object, &address, 0, null(), &mut size, data.as_mut_ptr().cast()) != 0 {
            return None;
        }
        data.truncate(size as usize);
        Some(data)
    }
}

fn number(object: u32, name: &[u8; 4]) -> Option<u32> {
    Some(u32::from_ne_bytes(property(object, name)?.get(..4)?.try_into().ok()?))
}

fn string(object: u32, name: &[u8; 4]) -> Option<String> {
    Cf(usize::from_ne_bytes(property(object, name)?.get(..8)?.try_into().ok()?) as Ptr).text()
}

fn symbol(name: &str) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    // SAFETY: a plain lookup among what is loaded.
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!p.is_null()).then_some(p)
}

fn selector(name: &str) -> Ptr {
    let name = CString::new(name).unwrap_or_default();
    // SAFETY: the name is copied.
    unsafe { sel_registerName(name.as_ptr()) }
}

/// Sends a message with at most one object and takes an object.
fn send(to: Ptr, what: &str, with: Option<Ptr>) -> Ptr {
    // SAFETY: called only with messages of these two shapes.
    unsafe {
        match with {
            Some(with) => std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Ptr, Ptr, Ptr) -> Ptr>(objc_msgSend)(to, selector(what), with),
            None => std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Ptr, Ptr) -> Ptr>(objc_msgSend)(to, selector(what)),
        }
    }
}

// ── Processes ───────────────────────────────────────────────────────────

/// `Safari` from `/Applications/Safari.app/Contents/…`: the program a file
/// belongs to is the outermost one around it.
fn app_of(path: &str) -> Option<&str> {
    path.split('/').find_map(|part| part.strip_suffix(".app"))
}

fn path_of(pid: u32) -> Option<String> {
    let mut path = vec![0u8; 4096];
    // SAFETY: the buffer's true size is passed.
    let n = unsafe { proc_pidpath(pid as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&path[..n as usize]).into_owned())
}

/// Who macOS holds responsible for a process: for the one that plays a web
/// page's sound that is Safari, which did not start it itself.
fn responsible(pid: u32) -> Option<u32> {
    let ask = symbol("responsibility_get_pid_responsible_for_pid")?;
    // SAFETY: a function of the system with this shape since macOS 10.14.
    let ask: unsafe extern "C" fn(i32) -> i32 = unsafe { std::mem::transmute(ask) };
    u32::try_from(unsafe { ask(pid as i32) }).ok().filter(|p| *p != 0)
}

fn parent(pid: u32) -> Option<u32> {
    // PROC_PIDT_SHORTBSDINFO: number, parent, group, state, name, …
    let mut info = [0u32; 16];
    // SAFETY: the structure is 64 bytes, and so is the buffer.
    let n = unsafe { proc_pidinfo(pid as i32, 13, 0, info.as_mut_ptr().cast(), 64) };
    (n >= 12).then_some(info[1])
}

fn processes() -> Vec<Process> {
    let mut pids = vec![0i32; 16_384];
    // SAFETY: the buffer's true size is passed.
    let n = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * 4) as i32) };
    pids.truncate(n.max(0) as usize);
    pids.into_iter()
        .filter(|p| *p > 0)
        .filter_map(|pid| {
            let pid = pid as u32;
            let path = path_of(pid)?;
            let file = path.rsplit('/').next().unwrap_or_default().to_string();
            let names = app_of(&path).map(str::to_string).into_iter().chain([file]).collect();
            // What launchd started for a program (a web page's sound for
            // Safari) belongs to the one that is responsible for it.
            let parent = parent(pid).filter(|p| *p > 1).or_else(|| responsible(pid).filter(|r| *r != pid)).unwrap_or(1);
            Some(Process { pid, parent, names })
        })
        .collect()
}

/// Core Audio's numbers of all processes that use sound, this one too.
fn objects() -> Vec<u32> {
    let all = property(SYSTEM, b"prs#").unwrap_or_default();
    all.chunks_exact(4).map(|b| u32::from_ne_bytes(b.try_into().unwrap_or_default())).collect()
}

/// Processes as Core Audio knows them, but for this one: its number, the
/// process, plays now.
fn players() -> Vec<(u32, u32, bool)> {
    let own = std::process::id();
    objects().into_iter().filter_map(|o| Some((o, number(o, b"ppid")?, number(o, b"piro") == Some(1)))).filter(|(_, pid, _)| *pid != own).collect()
}

pub fn running() -> Result<Vec<Running>> {
    let all = step("list the processes", processes);
    let find = |pid: u32| all.iter().find(|p| p.pid == pid);
    // An app by its name; what the system runs for an app, by the app's.
    let is_app = |p: &&Process| p.names.len() > 1;
    let named = |pid: u32| {
        let p = find(pid)?;
        let of = Some(p).filter(is_app).or_else(|| find(p.parent).filter(|_| parent(pid) == Some(1)).filter(is_app));
        of.unwrap_or(p).names.first().cloned()
    };
    Ok(step("list the players", players).into_iter().filter_map(|(_, pid, playing)| Some(Running { name: named(pid)?, pid, playing })).collect())
}

// ── A tap ───────────────────────────────────────────────────────────────

/// Sound of one tap: which, its rate, its channels, the samples, and when it
/// came: whoever takes it may have been held up.
type Part = (u32, u32, usize, Vec<f32>, Instant);

struct Feed {
    key: u32,
    rate: u32,
    to: Sender<Part>,
}

/// Runs on a thread of the system for each piece of sound.
unsafe extern "C" fn deliver(_: u32, _: Ptr, sound: *const Buffers, _: Ptr, _: *mut Buffers, _: Ptr, user: *mut c_void) -> Status {
    // SAFETY: `user` is the feed that `Tap` frees only after this can no
    // longer be called; the buffers are valid during the call.
    unsafe {
        let feed = &*user.cast::<Feed>();
        if sound.is_null() {
            return 0;
        }
        let buffers = std::slice::from_raw_parts(&raw const (*sound).first, (*sound).count as usize);
        let samples = |b: &Buffer| if b.data.is_null() { &[][..] } else { std::slice::from_raw_parts(b.data, b.bytes as usize / 4) };
        let (channels, all) = match buffers {
            [] => return 0,
            [one] => (one.channels.max(1) as usize, samples(one).to_vec()),
            // A buffer for each channel.
            [left, right, ..] => (2, samples(left).iter().zip(samples(right)).flat_map(|(l, r)| [*l, *r]).collect()),
        };
        let _ = feed.to.send((feed.key, feed.rate, channels, all, Instant::now()));
    }
    0
}

/// Runs on a thread of the system when the list of players changes.
unsafe extern "C" fn news(_: u32, _: u32, _: *const Address, user: *mut c_void) -> Status {
    // SAFETY: `user` is the sender that `News` made and never frees.
    let _ = unsafe { &*user.cast::<Sender<Part>>() }.send((NEWS, 0, 0, Vec::new(), Instant::now()));
    0
}

/// Says at once when a program begins to use sound.
struct News(*mut Sender<Part>);

impl News {
    fn of(to: Sender<Part>) -> News {
        let news = News(Box::into_raw(Box::new(to)));
        // SAFETY: the sender lives until `Drop`. Without this the regular
        // look finds it, a little later.
        unsafe { AudioObjectAddPropertyListener(SYSTEM, &PLAYERS, self::news, news.0.cast()) };
        news
    }
}

impl Drop for News {
    fn drop(&mut self) {
        // SAFETY: the same call as was added. The system may be in it just
        // now, so the sender is not freed: a few bytes for each listening.
        unsafe { AudioObjectRemovePropertyListener(SYSTEM, &PLAYERS, news, self.0.cast()) };
    }
}

/// Whose sound a tap gives, by Core Audio's numbers.
enum Whose {
    All,
    Only(Vec<u32>),
    AllBut(Vec<u32>),
}

struct Tap {
    tap: u32,
    device: u32,
    id: Ptr,
    feed: *mut Feed,
    /// When it last gave something, be it silence.
    last: Instant,
}

// SAFETY: numbers and pointers that belong to this tap alone; Core Audio takes
// these calls on any thread.
unsafe impl Send for Tap {}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: each part is undone only if it was made; after the call is
        // taken away nobody uses the feed.
        unsafe {
            if !self.id.is_null() {
                AudioDeviceStop(self.device, self.id);
                AudioDeviceDestroyIOProcID(self.device, self.id);
            }
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if let Some(end) = symbol("AudioHardwareDestroyProcessTap") {
                let end: unsafe extern "C" fn(u32) -> Status = std::mem::transmute(end);
                end(self.tap);
            }
            drop(Box::from_raw(self.feed));
        }
    }
}

fn check(status: Status) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    Err(format!("macOS did not let Meccha hear what is played (error {status}). Allow it in System Settings, Privacy & Security, Screen & System Audio Recording, for Meccha or the terminal it runs in, then start that again"))
}

impl Tap {
    fn on(key: u32, whose: &Whose, to: Sender<Part>) -> Result<Tap> {
        const OLD: &str = "Hearing what the computer plays needs macOS 14.2 or later; this Mac has an older one";
        let name = c"CATapDescription";
        // SAFETY: a lookup by name.
        let class = unsafe { objc_getClass(name.as_ptr()) };
        let create = symbol("AudioHardwareCreateProcessTap").filter(|_| !class.is_null()).ok_or(OLD)?;
        // SAFETY: the function's shape since macOS 14.2.
        let create: unsafe extern "C" fn(Ptr, *mut u32) -> Status = unsafe { std::mem::transmute(create) };
        // Both only repeat what goes to the loudspeakers; it goes on there.
        let (how, players) = match whose {
            Whose::Only(players) => ("initStereoMixdownOfProcesses:", players.as_slice()),
            Whose::AllBut(players) => ("initStereoGlobalTapButExcludeProcesses:", players.as_slice()),
            Whose::All => ("initStereoGlobalTapButExcludeProcesses:", &[][..]),
        };
        let list = Cf::array(&players.iter().map(|p| Cf::number(*p)).collect::<Vec<_>>());
        let description = Cf(send(send(class, "alloc", None), how, Some(list.0)));
        if description.0.is_null() {
            return Err(OLD.into());
        }
        let mut made = Tap { tap: 0, device: 0, id: null(), last: Instant::now(), feed: Box::into_raw(Box::new(Feed { key, rate: 48_000, to })) };
        // SAFETY: pointers valid for the call.
        check(step("make a tap", || unsafe { create(description.0, &mut made.tap) }))?;
        let uid = step("name of the tap", || string(made.tap, b"tuid")).ok_or("macOS made a tap without a name")?;
        // An `AudioStreamBasicDescription` begins with the rate.
        if let Some(rate) = step("form of the tap", || property(made.tap, b"tfmt")).and_then(|b| Some(f64::from_ne_bytes(b.get(..8)?.try_into().ok()?))).filter(|r| *r >= 8_000.0) {
            // SAFETY: nobody else has it yet.
            unsafe { (*made.feed).rate = rate as u32 };
        }
        // A device of our own, seen by nobody else, with the tap as its only
        // part. The empty list is the promise that no microphone is in it.
        let device = Cf::dictionary(&[
            ("uid", Cf::string(&format!("meccha-ears-{}-{uid}", std::process::id()))),
            ("name", Cf::string("Meccha hears")),
            ("private", Cf::truth(true)),
            ("stacked", Cf::truth(false)),
            // Not only when something plays: that comes half a second late.
            ("tapautostart", Cf::truth(false)),
            ("subdevices", Cf::array(&[])),
            ("taps", Cf::array(&[Cf::dictionary(&[("uid", Cf::string(&uid)), ("drift", Cf::truth(true))])])),
        ]);
        // SAFETY: the feed lives until `Drop` has taken the call away.
        unsafe {
            check(step("make its device", || AudioHardwareCreateAggregateDevice(device.0, &mut made.device)))?;
            check(step("add the call", || AudioDeviceCreateIOProcID(made.device, deliver, made.feed.cast(), &mut made.id)))?;
            check(step("start the device", || AudioDeviceStart(made.device, made.id)))?;
        }
        // The person may have taken their time to answer macOS.
        made.last = Instant::now();
        Ok(made)
    }
}

/// Silence can be believed only where nothing plays: macOS gives zeros where
/// it does not let Meccha hear, and now and then a tap goes on with zeros
/// though its program plays. A new tap hears again.
#[derive(Default)]
struct Trust {
    /// Something says that it plays, and since then only zeros came.
    silent: Option<Instant>,
    /// Sound was lost for sure.
    lost: bool,
    /// More than zeros came at some time.
    sounded: bool,
    /// So often new taps were made since.
    tried: u32,
    /// A doubtful time that ended with sound and was not told yet.
    past: Option<(Instant, Instant, &'static str)>,
}

/// A program may be silent for so long before that is odd.
const ODD: Duration = Duration::from_secs(2);

impl Trust {
    /// A piece of sound came.
    fn came(&mut self, loud: bool, now: Instant) {
        if loud {
            if let Some((since, why)) = self.odd(now) {
                self.past = Some((self.past.map_or(since, |p| p.0), now, why));
            }
            self.sounded = true;
            (self.lost, self.tried) = (false, 0);
            self.silent = self.silent.map(|_| now);
        }
    }

    /// Whether something plays now; `died`: when a tap gave its last.
    fn looked(&mut self, plays: bool, died: Option<Instant>, now: Instant) {
        if !plays {
            (self.silent, self.lost, self.tried) = (None, false, 0);
            return;
        }
        let since = *self.silent.get_or_insert(now);
        if let Some(died) = died {
            (self.silent, self.lost) = (Some(since.min(died)), true);
        }
    }

    /// Whether to try new taps now: after two seconds, then after twice as
    /// long each time, for a program may well play silence.
    fn again(&mut self, now: Instant) -> bool {
        let due = self.silent.is_some_and(|s| now.saturating_duration_since(s) >= ODD * 2u32.saturating_pow(self.tried.min(12)));
        self.tried += due as u32;
        due
    }

    /// Since when nothing came that should have, seen from `now`.
    fn odd(&self, now: Instant) -> Option<(Instant, &'static str)> {
        let since = self.silent?;
        let why = match (self.lost, self.sounded) {
            (true, _) => "macOS stopped passing the sound on for that time.",
            (false, true) => "It says that it played on, but macOS gave only silence: either it played silence, or macOS stopped passing its sound on. Only a look at the program tells which.",
            (false, false) => "It says that it plays, but macOS gave only silence. It does so where Meccha was not allowed to hear the system's sound: the person allows it in System Settings, Privacy & Security, Screen & System Audio Recording, for Meccha or the terminal it runs in.",
        };
        (self.lost || now.saturating_duration_since(since) >= ODD).then_some((since, why))
    }

    fn doubt(&mut self, now: Instant) -> Option<Doubt> {
        let ago = |at: Instant| now.saturating_duration_since(at);
        if let Some((from, to, why)) = self.past.take() {
            return Some(Doubt { from: ago(from), to: ago(to).max(Duration::from_nanos(1)), why });
        }
        self.odd(now).map(|(from, why)| Doubt { from: ago(from), to: Duration::ZERO, why })
    }
}

/// A tap on one program takes a while to begin, and it can be made only once
/// the program uses sound: its first half second would be missed. So before
/// that there is one on everybody who is not there yet. What it gives is held
/// back until it is known who came, and is used only if that is the program
/// alone; its own tap takes over as soon as it gives sound.
struct Early {
    tap: Tap,
    /// Those that were there before: not in it.
    but: Vec<u32>,
    held: VecDeque<Part>,
    /// The program came; this one of its taps goes on with the sound.
    heir: Option<u32>,
    /// Since when somebody else is in it too: from then on it is not used.
    spoiled: Option<Instant>,
    /// Its latest piece was silent.
    silent: bool,
}

/// Sound that is held back for longer than this belongs to nobody.
const HELD: Duration = Duration::from_secs(2);

impl Early {
    fn new(tap: Tap, but: Vec<u32>) -> Early {
        Early { tap, but, held: VecDeque::new(), heir: None, spoiled: None, silent: true }
    }
}

/// A tap that was made beside the reading: which, without whom, and the tap.
type Made = (u32, Vec<u32>, Result<Tap>);

fn silent(sound: &[f32]) -> bool {
    sound.iter().all(|s| *s == 0.0)
}

pub struct Mac {
    target: Target,
    mixer: Mixer,
    began: Instant,
    looked: Instant,
    /// By Core Audio's number of the process, or under [`ALL`].
    taps: HashMap<u32, Tap>,
    early: Option<Early>,
    /// The one that went on with the sound of [`Early`], also in the mixer.
    heir: Option<u32>,
    making: HashSet<u32>,
    made: (Sender<Made>, Receiver<Made>),
    sound: Receiver<Part>,
    to: Sender<Part>,
    open: Option<bool>,
    trust: Trust,
    _news: Option<News>,
}

impl Mac {
    pub fn open(target: &Target) -> Result<Mac> {
        let (to, sound) = channel();
        let now = Instant::now();
        let mut ears = Mac { target: target.clone(), mixer: Mixer::default(), began: now, looked: now, taps: HashMap::new(), early: None, heir: None, making: HashSet::new(), made: channel(), sound, to, open: None, trust: Trust::default(), _news: None };
        if *target == Target::Everything {
            ears.taps.insert(ALL, Tap::on(ALL, &Whose::All, ears.to.clone())?);
        } else {
            ears._news = Some(step("news of players", || News::of(ears.to.clone())));
            step("look for the program", || ears.look())?;
            if ears.waits() {
                // Before anybody is told to start the program.
                let but = step("list who uses sound", objects);
                ears.early = Some(Early::new(Tap::on(EARLY, &Whose::AllBut(but.clone()), ears.to.clone())?, but));
            }
        }
        // The first time macOS asks the person, and all waits for that.
        ears.began = Instant::now();
        Ok(ears)
    }

    /// A program was named that uses no sound yet.
    fn waits(&self) -> bool {
        self.target != Target::Everything && self.open == Some(false) && self.taps.is_empty()
    }

    /// Makes a tap while the sound goes on being read.
    fn make(&mut self, key: u32, but: Vec<u32>) {
        if !self.making.insert(key) {
            return;
        }
        let (made, to) = (self.made.0.clone(), self.to.clone());
        std::thread::spawn(move || {
            let whose = if key == EARLY { Whose::AllBut(but.clone()) } else { Whose::Only(vec![key]) };
            let tap = Tap::on(key, &whose, to.clone());
            let _ = made.send((key, but, tap));
            let _ = to.send((NEWS, 0, 0, Vec::new(), Instant::now()));
        });
    }

    /// Takes in what [`Self::make`] has made.
    fn finished(&mut self) -> Result<()> {
        while let Ok((key, but, tap)) = self.made.1.try_recv() {
            self.making.remove(&key);
            match tap {
                Ok(tap) if key == EARLY => self.early = Some(Early::new(tap, but)).filter(|_| self.waits()),
                Ok(tap) => drop(self.taps.insert(key, tap)),
                // It may just have ended; and without the early one only a
                // beginning is missed.
                Err(why) if key != EARLY && players().iter().any(|(o, ..)| *o == key) => return Err(why),
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// One piece of sound.
    fn takes(&mut self, (key, rate, channels, sound, at): Part) {
        let quiet = silent(&sound);
        let mut stream = key;
        if key == EARLY {
            let Some(early) = &mut self.early else { return };
            early.tap.last = early.tap.last.max(at);
            early.silent = quiet;
            if early.heir.is_none() {
                // Silence before anything is played is no beginning.
                if !quiet || !early.held.is_empty() {
                    early.held.push_back((key, rate, channels, sound, at));
                }
                while early.held.front().is_some_and(|p| at.saturating_duration_since(p.4) > HELD) {
                    early.held.pop_front();
                }
                return;
            }
            if early.spoiled.is_some() {
                return;
            }
        } else {
            let Some(tap) = self.taps.get_mut(&key) else { return };
            tap.last = at;
            if let Some(early) = &self.early {
                // A new tap may begin with silence although its program plays.
                let goes_on = early.heir == Some(key) && (!quiet || early.silent || early.spoiled.is_some());
                if early.heir.is_some() && !goes_on {
                    return;
                }
                if goes_on {
                    if let Some(since) = early.spoiled {
                        self.trust.past = Some((since, at, "Another program began to play at the same moment, and macOS cannot tell the two apart at first."));
                    }
                    (self.heir, self.early) = (Some(key), None);
                }
            }
            if self.heir == Some(key) {
                stream = EARLY;
            }
        }
        self.trust.came(!quiet, at);
        self.mixer.add(stream as u64, rate, channels, &sound, at.saturating_duration_since(self.began));
    }

    /// Who came, for the early tap: `ours` of all that use sound now.
    fn came(&mut self, ours: &[u32], all: &[u32]) {
        let Some(early) = &mut self.early else { return };
        let others = all.iter().any(|o| !early.but.contains(o) && !ours.contains(o));
        if early.heir.is_some() {
            if others && early.spoiled.is_none() {
                early.spoiled = Some(Instant::now());
            }
        } else if others {
            // Not to be told apart: made anew without them.
            self.early = None;
        } else if let Some(first) = ours.first() {
            early.heir = Some(*first);
            for part in std::mem::take(&mut early.held) {
                self.takes(part);
            }
        }
    }

    /// Taps what belongs to the program and is not tapped yet.
    fn look(&mut self) -> Result<()> {
        self.finished()?;
        let looked = Instant::now();
        self.looked = looked;
        let players = players();
        let plays = players.iter().any(|(o, _, playing)| *playing && (self.taps.contains_key(o) || self.taps.contains_key(&ALL)));
        let heir = self.heir;
        let place = move |o: u32| if heir == Some(o) { EARLY as u64 } else { o as u64 };
        self.early = self.early.take().filter(|e| looked.saturating_duration_since(e.tap.last) < STILL);
        let mixer = &mut self.mixer;
        let mut last: Option<Instant> = None;
        self.taps.retain(|o, tap| {
            // Not by the time the questions above took.
            let lives = looked.saturating_duration_since(tap.last) < STILL;
            if !lives {
                mixer.remove(place(*o));
                last = Some(last.map_or(tap.last, |l| l.min(tap.last)));
            }
            lives
        });
        self.trust.looked(plays, last, Instant::now());
        let again = self.trust.again(Instant::now());
        if again {
            self.taps.drain().for_each(|(o, _)| self.mixer.remove(place(o)));
        }
        let died = last.is_some() || again;
        if self.target == Target::Everything {
            if died {
                self.taps.insert(ALL, Tap::on(ALL, &Whose::All, self.to.clone())?);
            }
            return Ok(());
        }
        // Only when one is new or gone is it worth asking who they are.
        let known = |o: &u32| self.taps.contains_key(o);
        if self.open.is_some() && !died && !(self.waits() && self.early.is_none()) && players.iter().all(|(o, _, _)| known(o)) && self.taps.len() == players.len() {
            return Ok(());
        }
        let all = processes();
        let heads = heads(self.target.name(), self.target.pid(), &all);
        let ours: Vec<u32> = players.iter().filter(|(_, pid, _)| under(*pid, &heads, &all) || all.iter().any(|p| p.pid == *pid && self.target.pid().is_none() && means(self.target.name(), &p.names))).map(|(o, _, _)| *o).collect();
        let mixer = &mut self.mixer;
        self.taps.retain(|o, _| ours.contains(o) || { mixer.remove(place(*o)); false });
        self.heir = self.heir.filter(|o| ours.contains(o));
        self.came(&ours, &players.iter().map(|p| p.0).collect::<Vec<_>>());
        if self.early.as_ref().is_some_and(|e| e.heir.is_some_and(|h| !ours.contains(&h))) {
            // It ended before its own tap was there.
            self.early = None;
            self.mixer.remove(EARLY as u64);
        }
        let covered = self.early.is_some();
        for object in &ours {
            if covered && !self.taps.contains_key(object) {
                self.make(*object, Vec::new());
            } else if !self.taps.contains_key(object) && !self.making.contains(object) {
                match Tap::on(*object, &Whose::Only(vec![*object]), self.to.clone()) {
                    Ok(tap) => drop(self.taps.insert(*object, tap)),
                    // It may just have ended.
                    Err(why) if self::players().iter().any(|(o, ..)| o == object) => return Err(why),
                    Err(_) => {}
                }
            }
        }
        let first = self.open.is_none();
        self.open = Some(!ours.is_empty());
        if self.waits() && self.early.is_none() && !first {
            self.make(EARLY, objects());
        }
        Ok(())
    }
}

impl Played for Mac {
    fn read(&mut self) -> Result<Vec<f32>> {
        let mut next = match self.sound.recv_timeout(MOMENT) {
            Ok(part) => Some(part),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        };
        let mut news = false;
        while let Some(part) = next {
            news |= part.0 == NEWS;
            self.takes(part);
            next = self.sound.try_recv().ok();
        }
        if news || self.looked.elapsed() >= LOOK {
            self.look()?;
        }
        Ok(self.mixer.take(self.began.elapsed()))
    }

    fn open(&self) -> Option<bool> {
        self.open
    }

    fn doubt(&mut self) -> Option<Doubt> {
        self.trust.doubt(Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_is_believed_only_where_nothing_plays() {
        let start = Instant::now();
        let at = |s: f64| start + Duration::from_secs_f64(s);
        let why = |t: &mut Trust, s: f64| t.doubt(at(s)).map(|d| (d.from.as_secs_f64().round(), d.why));
        let mut t = Trust::default();
        t.looked(false, None, at(0.0));
        assert!(why(&mut t, 60.0).is_none(), "nothing plays: that is silence");
        t.looked(true, None, at(60.0));
        assert!(why(&mut t, 61.0).is_none());
        assert!(why(&mut t, 63.0).is_some_and(|(ago, why)| ago == 3.0 && why.contains("System Settings")));
        t.came(true, at(64.0));
        t.came(false, at(65.0));
        // What is over is told once, with its end.
        let over = t.doubt(at(65.0)).unwrap();
        assert_eq!((over.from.as_secs_f64().round(), over.to.as_secs_f64().round()), (5.0, 1.0));
        assert!(why(&mut t, 65.0).is_none());
        assert!(why(&mut t, 70.0).is_some_and(|(ago, why)| ago == 6.0 && why.contains("either it played silence")));
        t.looked(false, None, at(71.0));
        assert!(why(&mut t, 90.0).is_none(), "it has ended");
        t.looked(true, Some(at(91.0)), at(92.0));
        assert!(why(&mut t, 92.0).is_some_and(|(ago, why)| ago == 1.0 && why.contains("stopped passing")));
        t.came(true, at(92.5));
        assert!(t.doubt(at(93.0)).is_some_and(|d| !d.to.is_zero()));
        assert!(why(&mut t, 93.0).is_none());
        // New taps after 2, 4, 8 seconds of zeros, and from the start again
        // once something came.
        let tried: Vec<u32> = (93..110).filter(|s| t.again(at(*s as f64))).collect();
        assert_eq!(tried, [95, 97, 101, 109]);
        t.came(true, at(110.0));
        assert!(!t.again(at(111.0)) && t.again(at(112.0)));
    }

    #[test]
    fn a_program_is_the_app_around_its_file() {
        assert_eq!(app_of("/Applications/Google Chrome.app/Contents/Frameworks/X.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper"), Some("Google Chrome"));
        assert_eq!(app_of("/usr/bin/afplay"), None);
        let own = processes().into_iter().find(|p| p.pid == std::process::id()).expect("this process is listed");
        assert!(own.names[0].starts_with("meccha_ears") && own.parent > 0, "{own:?}");
    }

    #[test]
    fn dictionaries_and_texts_go_to_the_system_and_back() {
        assert_eq!(Cf::string("Größe").text().as_deref(), Some("Größe"));
        assert!(!Cf::dictionary(&[("a", Cf::truth(true)), ("b", Cf::array(&[Cf::number(7)]))]).0.is_null());
    }
}
