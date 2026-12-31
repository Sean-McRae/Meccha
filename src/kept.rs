//! The pictures the agent was shown of a program or a page, whole, for as
//! long as the chat is there: when a report or a guide is written, how it
//! looked at the time cannot be looked at any more. Nobody has to know
//! beforehand which picture will matter.
//!
//! - They lie in the chat's own folder, for the person's account only, and
//!   never in a project by themselves. A chat that is not saved keeps none.
//! - What is only the person's never comes here: the hands give out no picture
//!   of a password program, and none of the whole desktop while one is open
//!   there. Pictures of the camera are not kept.
//! - They stay until the person deletes them. Only where they chose it in the
//!   settings do those of a chat go some time after it was last used
//!   ([`days`]), or the oldest when a chat has more than so much ([`limit`]).
//!   Whoever asks for one that went is told. What was saved by name is the
//!   person's file, and one whose file is named in the chat, in a report for
//!   example, is in use: neither goes by itself.
//! - They are written beside the work, while the answer is packed, and the
//!   answer waits for them: what it shows is kept when it goes out.
//! - A chat and its helpers have one row of numbers, and each finds the
//!   pictures of the others: a helper is often the one who looks.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};

/// Bytes the pictures of one chat may take together, as [`limit`] said last.
static MOST: AtomicU64 = AtomicU64::new(u64::MAX);
const INDEX: &str = "index.jsonl";

/// One picture, a line in the list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Shown {
    /// What it is asked for by: the number of a picture of the desktop, or
    /// the path the browser gave.
    pub name: String,
    /// Its file here.
    pub file: String,
    pub at: String,
    /// The size it was seen in: places are said in these pixels.
    pub seen: (u32, u32),
    /// The program and window, or the page.
    #[serde(default)]
    pub of: String,
    /// What was done just before.
    #[serde(default)]
    pub after: String,
    /// What was read there, and where: x, y, width, height as it was seen.
    #[serde(default)]
    pub words: Vec<(String, [i32; 4])>,
}

/// What is written beside the work.
enum Work {
    /// In the folder of this session.
    Keep { session_dir: PathBuf, picture: Source, shown: Box<Shown>, most: u64 },
    /// Those of chats that were not used for so many days go.
    Tidy { root: PathBuf, days: u64 },
    /// All before it is done.
    Done(Sender<()>),
}

/// Where the pixels come from.
pub enum Source {
    Pixels(meccha_desk::picture::Picture),
    File(PathBuf),
}

fn dir(session_dir: &Path) -> PathBuf {
    session_dir.join("pictures")
}

/// A chat that is saved has a file beside its folder; a helper's folder lies
/// in that of its chat.
fn saved(session_dir: &Path) -> bool {
    session_dir.ancestors().any(|d| d.extension().is_some_and(|e| e == "files") && d.with_extension("jsonl").is_file())
}

fn writer() -> &'static Mutex<Sender<Work>> {
    static WRITER: OnceLock<Mutex<Sender<Work>>> = OnceLock::new();
    WRITER.get_or_init(|| {
        let (to, work) = channel();
        std::thread::spawn(move || {
            let mut takes: HashMap<PathBuf, u64> = HashMap::new();
            for one in work {
                match one {
                    Work::Keep { session_dir, picture, shown, most } => {
                        // One that could not be written is not in the list,
                        // and whoever asks for it hears that.
                        let _ = write(&session_dir, &picture, *shown, most, &mut takes);
                    }
                    Work::Tidy { root, days } => {
                        tidy(&root, std::time::Duration::from_secs(days.saturating_mul(86_400)));
                    }
                    Work::Done(tell) => {
                        let _ = tell.send(());
                    }
                }
            }
        });
        Mutex::new(to)
    })
}

fn give(work: Work) {
    let _ = writer().lock().unwrap_or_else(|p| p.into_inner()).send(work);
}

/// Wait until every picture given so far is there.
pub fn settled() {
    let (tell, done) = channel();
    give(Work::Done(tell));
    let _ = done.recv_timeout(std::time::Duration::from_secs(20));
}

/// The same before an answer goes out. A disk that hangs does not hold up the
/// work: it is written when it can be.
pub async fn written() {
    let (tell, done) = channel();
    give(Work::Done(tell));
    let _ = tokio::task::spawn_blocking(move || done.recv_timeout(std::time::Duration::from_secs(2))).await;
    crate::pace::mark("kept");
}

/// The folder of the chat a session belongs to: that of a helper lies in it.
fn chat_of(session_dir: &Path) -> PathBuf {
    let mut dir = session_dir;
    while let Some(up) = dir.parent().filter(|p| p.file_name().is_some_and(|n| n == "subagents")).and_then(Path::parent) {
        dir = up;
    }
    dir.to_path_buf()
}

fn folders_in(d: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect()
}

/// The folders with the pictures of a chat and all of its helpers.
fn row(chat: &Path) -> Vec<PathBuf> {
    let (mut out, mut open) = (Vec::new(), vec![chat.to_path_buf()]);
    while let Some(d) = open.pop() {
        out.push(dir(&d));
        open.extend(folders_in(&d.join("subagents")));
    }
    out.retain(|d| std::fs::symlink_metadata(d).is_ok_and(|m| m.is_dir()));
    out
}

/// The days they are kept after the chat was last used, as the person chose
/// (`computer.pictures` in the config file). `None`: until they delete them.
/// What is not understood deletes nothing.
pub fn days(app: &crate::config::AppConfigFile) -> Option<u64> {
    app.computer.as_ref()?.get("pictures")?.as_u64().filter(|d| *d > 0)
}

/// The megabytes the pictures of one chat may take, as the person chose
/// (`computer.pictures_limit`). `None`: there is no limit.
pub fn limit(app: &crate::config::AppConfigFile) -> Option<u64> {
    app.computer.as_ref()?.get("pictures_limit")?.as_u64().filter(|mb| *mb > 0)
}

/// What was done last in a session, for the pictures that only look: `did` is
/// this call, if it did something.
pub fn after(session: &str, did: Option<String>) -> String {
    static LAST: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    let last = last.get_or_insert_with(HashMap::new);
    if let Some(did) = did {
        last.insert(session.to_string(), did);
    }
    last.get(session).cloned().unwrap_or_default()
}

/// Before the first picture of this session in this program: the numbers go
/// on where they were, and the old ones of other chats go.
pub fn begin(ctx: &crate::tools::ToolContext) {
    MOST.store(limit(&ctx.runtime.app_config).map_or(u64::MAX, |mb| mb.saturating_mul(1_000_000)), Ordering::Relaxed);
    static BEGUN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut begun = BEGUN.lock().unwrap_or_else(|p| p.into_inner());
    if begun.contains(&ctx.session_id) {
        return;
    }
    if begun.is_empty() {
        if let Some(days) = days(&ctx.runtime.app_config) {
            give(Work::Tidy { root: crate::sessions::sessions_root(), days });
        }
    }
    begun.push(ctx.session_id.clone());
    let chat = chat_of(&ctx.session_dir);
    meccha_desk::hands::counted(&ctx.session_id, &chat.to_string_lossy(), last_number(&chat));
}

/// One that was saved by name.
struct Saved {
    file: PathBuf,
    /// The chat, and its picture.
    chat: PathBuf,
    name: String,
    /// How the file was then.
    was: (u64, Option<std::time::SystemTime>),
}

static COPIES: Mutex<Vec<Saved>> = Mutex::new(Vec::new());

fn is_now(file: &Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    std::fs::metadata(file).ok().map(|m| (m.len(), m.modified().ok()))
}

/// This file is that picture of the chat from now on, until somebody changes it.
pub fn copy_is(session_dir: &Path, file: &Path, name: &str) {
    let Some(was) = is_now(file) else { return };
    let mut all = COPIES.lock().unwrap_or_else(|p| p.into_inner());
    all.retain(|c| c.file != file);
    all.push(Saved { file: file.to_path_buf(), chat: chat_of(session_dir), name: name.to_string(), was });
}

/// The picture of the chat that a file is a copy of.
pub fn copied(session_dir: &Path, file: &Path) -> Option<Shown> {
    let chat = chat_of(session_dir);
    let name = COPIES.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|c| c.file == file && c.chat == chat).filter(|c| is_now(file) == Some(c.was)).map(|c| c.name.clone())?;
    Some(find(session_dir, &name)?.ok()?.0)
}

/// Save the picture this answer shows under the name the agent gave, and say
/// where it is. The person is asked where a new file needs their yes.
pub async fn save_as(ctx: &crate::tools::ToolContext, to: &str, name: &str) -> String {
    let to = crate::config::resolve_user_path(to.trim(), &ctx.cwd);
    let _ = tokio::task::spawn_blocking(settled).await;
    let not = |why: String| format!("The picture was not saved: {why}");
    let (shown, from) = match find(&ctx.session_dir, name) {
        Some(Ok(there)) => there,
        Some(Err(why)) => return not(why),
        None => return not("it could not be kept".into()),
    };
    let bytes = match std::fs::read(&from) {
        Ok(b) => b,
        Err(e) => return not(e.to_string()),
    };
    let Some((kind, w, h)) = crate::tools::fs_tools::image_info(&bytes) else { return not("it is no picture".into()) };
    // Named as what it is.
    let is = kind.trim_start_matches("image/");
    let fits = to.extension().is_some_and(|e| e.eq_ignore_ascii_case(is) || is == "jpeg" && e.eq_ignore_ascii_case("jpg"));
    let to = if fits { to } else { to.with_extension(if is == "jpeg" { "jpg" } else { is }) };
    let note = match crate::tools::listen::may_keep(ctx, &to, "a picture of what was just shown").await {
        Ok(note) => note,
        Err(why) => return not(why),
    };
    if let Err(why) = crate::tools::fs_tools::save_made(ctx, &to, &bytes) {
        return not(why);
    }
    let of = if shown.of.is_empty() { String::new() } else { format!(" of {}", shown.of) };
    let said = format!("Saved in full size{of}: {} ({w}x{h}, {} KB).", crate::tools::fs_tools::rel_display(&ctx.cwd, &to), bytes.len().div_ceil(1024));
    copy_is(&ctx.session_dir, &to, name);
    note.map_or(said.clone(), |n| format!("{said} The person said: {n}"))
}

/// The file name in `keep`, taken out of a call: it is for Meccha.
pub fn asked(input: &mut serde_json::Value) -> Option<String> {
    let of = |v: &mut serde_json::Value| v.as_object_mut().and_then(|o| o.shift_remove("keep")).and_then(|k| k.as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_string));
    of(input).or_else(|| input.get_mut("params").and_then(of))
}

/// Said where `keep` stands in one of several steps: only the answer as a
/// whole has a picture to save.
pub fn in_a_step(input: &serde_json::Value) -> Option<&'static str> {
    let steps = [&input["steps"], &input["params"]["steps"]].into_iter().filter_map(|s| s.as_array()).flatten();
    steps.into_iter().any(|s| s.get("keep").is_some() || s["params"].get("keep").is_some()).then_some("\n\"keep\" in a step saved nothing. Every picture you were shown is there: Mark saves one by its number or path.")
}

/// The pictures of every chat, with when each chat was last used.
fn all_of(root: &Path) -> Vec<(PathBuf, Option<std::time::SystemTime>)> {
    let chats = folders_in(root).into_iter().flat_map(|project| folders_in(&project)).filter(|d| d.extension().is_some_and(|e| e == "files"));
    chats
        .flat_map(|chat| {
            let used = std::fs::metadata(chat.with_extension("jsonl")).and_then(|m| m.modified()).ok();
            row(&chat).into_iter().map(move |d| (d, used))
        })
        .collect()
}

/// How many went. A chat of which nobody can say when it was used is not old.
fn tidy(root: &Path, age: std::time::Duration) -> usize {
    let old = |used: &Option<std::time::SystemTime>| used.is_some_and(|t| t.elapsed().is_ok_and(|e| e > age));
    let mut gone = 0;
    for (dir, _) in all_of(root).iter().filter(|(d, used)| old(used) && files_of(d).next().is_some()) {
        if let Some(used) = dir.parent().and_then(|session| in_use(&chat_of(session))) {
            gone += forget(dir, &used);
        }
    }
    gone
}

/// Delete the pictures of one folder but these, and say how many went. The
/// list stays with their names, so that no number is given twice and whoever
/// asks for one hears that it is gone; what was seen in them goes.
fn forget(dir: &Path, but: &HashSet<String>) -> usize {
    let mut list = list(dir);
    let ours: HashSet<String> = list.iter().map(|s| s.file.clone()).collect();
    let gone = ours.iter().filter(|file| !but.contains(*file) && std::fs::remove_file(dir.join(file)).is_ok()).count();
    // Those that made room before are named here too.
    let lost: HashSet<&String> = ours.iter().filter(|file| !dir.join(file).exists()).collect();
    if !lost.is_empty() {
        for s in list.iter_mut().filter(|s| lost.contains(&s.file)) {
            (s.of, s.after, s.words) = Default::default();
        }
        let text: String = list.iter().filter_map(|s| serde_json::to_string(s).ok()).map(|line| line + "\n").collect();
        let part = dir.join(INDEX).with_extension("part");
        let _ = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, dir.join(INDEX)));
    }
    gone
}

/// The pictures of a chat whose files are named in it or in the work of its
/// helpers: a report shows them, or the person spoke of them. Meccha itself
/// never says these names. `None`: it cannot be read, so nobody knows.
fn in_use(chat: &Path) -> Option<HashSet<String>> {
    use std::io::Read as _;
    let (mut texts, mut open) = (vec![chat.with_extension("jsonl")], vec![chat.to_path_buf()]);
    while let Some(d) = open.pop() {
        for e in std::fs::read_dir(&d).ok()? {
            let (path, kind) = e.and_then(|e| Ok((e.path(), e.file_type()?))).ok()?;
            if kind.is_dir() && path.file_name().is_some_and(|n| n != "pictures") {
                open.push(path);
            } else if kind.is_file() && path.extension().is_some_and(|x| x == "jsonl") {
                texts.push(path);
            }
        }
    }
    /// Letters of a name before its dot, and as many as a kind has at most.
    const NAME: usize = 16;
    const KIND: usize = 5;
    let mut out = HashSet::new();
    for path in texts {
        let mut file = std::fs::File::open(path).ok()?;
        let mut piece: Vec<u8> = Vec::new();
        loop {
            let more = std::io::Read::by_ref(&mut file).take(1 << 20).read_to_end(&mut piece).ok()?;
            for dot in NAME..piece.len() {
                if piece[dot] == b'.' && piece[dot - NAME..dot].iter().all(u8::is_ascii_hexdigit) {
                    let kind = piece[dot + 1..].iter().take(KIND).take_while(|c| c.is_ascii_alphanumeric()).count();
                    out.insert(String::from_utf8_lossy(&piece[dot - NAME..dot + 1 + kind]).to_lowercase());
                }
            }
            if more == 0 {
                break;
            }
            // A name may lie across two pieces.
            piece.drain(..piece.len().saturating_sub(NAME + 1 + KIND));
        }
    }
    Some(out)
}

/// What the pictures of a chat or of all take, or what went when they were
/// deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Sum {
    pub pictures: usize,
    pub bytes: u64,
    /// How many are named in their chat, as a report does that shows them, or
    /// may be: those stay. Not counted when asked about all chats, whose texts
    /// would all have to be read.
    pub in_use: usize,
    /// Chats left out because Meccha works in them now.
    pub working: usize,
    /// Bytes of the copies that the desktop app shows in its chats. They are a
    /// part of the chat and go only with it.
    pub shown: u64,
}

/// One chat, or all that have pictures.
fn chats(root: &Path, chat: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = match chat {
        Some(one) => vec![one.to_path_buf()],
        None => all_of(root).iter().filter_map(|(d, _)| d.parent().map(chat_of)).collect(),
    };
    out.dedup();
    out.retain(|c| row(c).iter().any(|d| files_of(d).next().is_some()));
    out
}

/// What the pictures of this chat take, or those of all.
pub fn takes(chat: Option<&Path>) -> Sum {
    takes_in(&crate::sessions::sessions_root(), chat)
}

fn takes_in(root: &Path, chat: Option<&Path>) -> Sum {
    let of_app = |chat: &Path| crate::daemon::janitor::copies::with_helpers(chat).iter().map(|dir| size_of(&dir.join("views"))).sum::<u64>();
    let shown = match chat {
        Some(one) => of_app(one),
        None => folders_in(root).iter().flat_map(|project| folders_in(project)).map(|chat| of_app(&chat)).sum(),
    };
    let mut sum = Sum { shown, ..Sum::default() };
    for one in chats(root, chat) {
        let used = chat.map(|_| in_use(&one));
        for (path, size) in row(&one).iter().flat_map(|d| files_of(d)) {
            sum.pictures += 1;
            sum.bytes += size;
            let named = |used: &HashSet<String>| path.file_name().is_some_and(|n| used.contains(&*n.to_string_lossy()));
            sum.in_use += used.as_ref().is_some_and(|used| used.as_ref().is_none_or(named)) as usize;
        }
    }
    sum
}

/// Delete the pictures of this chat, or of all, because the person said so.
/// Says what went, and what stays because it is in use.
pub fn forget_all(chat: Option<&Path>) -> Sum {
    settled();
    forget_in(&crate::sessions::sessions_root(), chat)
}

fn forget_in(root: &Path, chat: Option<&Path>) -> Sum {
    let mut sum = Sum::default();
    for one in chats(root, chat) {
        // Whoever works there writes into the same list.
        let Some(_working) = crate::sessions::held::Working::begin(&one.with_extension("jsonl")) else {
            sum.working += 1;
            continue;
        };
        let used = in_use(&one);
        for dir in row(&one) {
            let before = size_of(&dir);
            if let Some(used) = &used {
                sum.pictures += forget(&dir, used);
            }
            sum.bytes += before.saturating_sub(size_of(&dir));
            sum.in_use += files_of(&dir).count();
        }
    }
    sum
}

/// Keep a picture of this chat.
pub fn keep(session_dir: &Path, picture: Source, mut shown: Shown) {
    if saved(session_dir) {
        // The list is text on the disk, as the chat is: no known key in it.
        let clean = |s: &mut String| {
            if let std::borrow::Cow::Owned(new) = crate::security::secrets::redact_persisted(s) {
                *s = new;
            }
        };
        clean(&mut shown.of);
        clean(&mut shown.after);
        shown.words.iter_mut().for_each(|w| clean(&mut w.0));
        give(Work::Keep { session_dir: session_dir.to_path_buf(), picture, shown: Box::new(shown), most: MOST.load(Ordering::Relaxed) });
    }
}

fn write(session_dir: &Path, picture: &Source, mut shown: Shown, most: u64, takes: &mut HashMap<PathBuf, u64>) -> Result<(), String> {
    use std::hash::{Hash as _, Hasher as _};
    let (dir, chat) = (&dir(session_dir), chat_of(session_dir));
    let said = |e: std::io::Error| e.to_string();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    let bytes = match picture {
        Source::Pixels(p) => {
            (p.w, p.h, &p.rgb).hash(&mut hash);
            None
        }
        Source::File(f) => {
            let bytes = std::fs::read(f).map_err(said)?;
            bytes.hash(&mut hash);
            Some(bytes)
        }
    };
    let kind = match &bytes {
        Some(b) => crate::tools::fs_tools::image_info(b).ok_or("it is no picture")?.0.trim_start_matches("image/").to_string(),
        None => "png".to_string(),
    };
    shown.file = format!("{:016x}.{kind}", hash.finish());
    let path = dir.join(&shown.file);
    if !dir.is_dir() {
        std::fs::create_dir_all(dir).map_err(said)?;
        // The person may have deleted them all.
        takes.remove(&chat);
        meccha_sys::fs::make_private(dir);
    }
    // The same picture is one file, however often it was seen.
    if !path.is_file() {
        let bytes = match (bytes, picture) {
            (Some(b), _) => b,
            (None, Source::Pixels(p)) => p.png()?,
            (None, Source::File(_)) => return Err("nothing was read".into()),
        };
        // Whole or not at all, also when the program is ended here.
        let part = path.with_extension("part");
        std::fs::write(&part, &bytes).map_err(said)?;
        std::fs::rename(&part, &path).map_err(said)?;
        let new = bytes.len() as u64;
        let sum = takes.entry(chat.clone()).or_insert_with(|| row(&chat).iter().map(|d| size_of(d)).sum::<u64>().saturating_sub(new));
        *sum += new;
        if *sum > most {
            *sum = make_room(&chat, most, &path);
        }
    }
    let line = serde_json::to_string(&shown).map_err(|e| e.to_string())?;
    let mut index = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(INDEX)).map_err(said)?;
    writeln!(index, "{line}").map_err(said)
}

fn files_of(dir: &Path) -> impl Iterator<Item = (PathBuf, u64)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name() != INDEX).filter_map(|e| Some((e.path(), e.metadata().ok().filter(|m| m.is_file())?.len())))
}

fn size_of(dir: &Path) -> u64 {
    files_of(dir).map(|(_, size)| size).sum()
}

/// The oldest that nobody uses go until a tenth is free. What is left takes so
/// many bytes.
fn make_room(chat: &Path, most: u64, but: &Path) -> u64 {
    let used = in_use(chat);
    let (mut files, mut left) = (Vec::new(), 0);
    for dir in row(chat) {
        let list = list(&dir);
        for (path, size) in files_of(&dir) {
            left += size;
            // One that was seen again later counts from then, and one that is
            // not in the list is not ours.
            let last = list.iter().enumerate().rev().find(|(_, s)| path.file_name() == Some(s.file.as_ref()));
            if let Some((i, s)) = last.filter(|(_, s)| used.as_ref().is_some_and(|u| !u.contains(&s.file))) {
                files.push(((s.at.clone(), i), path, size));
            }
        }
    }
    files.sort();
    for (_, path, size) in files {
        if left <= most / 10 * 9 {
            break;
        }
        if path != but && std::fs::remove_file(&path).is_ok() {
            left -= size;
        }
    }
    left
}

fn list(dir: &Path) -> Vec<Shown> {
    let text = std::fs::read_to_string(dir.join(INDEX)).unwrap_or_default();
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// The highest number a picture of the desktop has in this chat.
fn last_number(chat: &Path) -> u32 {
    row(chat).iter().flat_map(|d| list(d)).filter_map(|s| s.name.parse().ok()).max().unwrap_or(0)
}

/// The picture asked for by its number or its path, with its file: the
/// agent's own, or one of another agent of this chat. `None`: no picture of
/// the chat has this name. An error: it had, and is gone.
pub fn find(session_dir: &Path, name: &str) -> Option<Result<(Shown, PathBuf), String>> {
    let (own, name) = (dir(session_dir), name.trim());
    let others = row(&chat_of(session_dir)).into_iter().filter(|d| *d != own);
    // Two browsers have files of the same name: of another agent's the whole
    // path is needed.
    let file = |s: &Shown| !name.is_empty() && Path::new(&s.name).file_name() == Some(name.as_ref());
    let (dir, shown) = list(&own)
        .into_iter()
        .rev()
        .find(|s| s.name == name || file(s))
        .map(|s| (own.clone(), s))
        .or_else(|| others.into_iter().find_map(|d| list(&d).into_iter().rev().find(|s| s.name == name).map(|s| (d, s))))?;
    let path = dir.join(&shown.file);
    if !path.is_file() {
        let first = list(&dir).into_iter().find(|s| dir.join(&s.file).is_file()).map(|s| format!(". The oldest there is: {}", s.name));
        return Some(Err(format!("picture {name} is no longer there: the person deleted it, or the time or the size they set for pictures was over{}", first.unwrap_or_default())));
    }
    Some(Ok((shown, path)))
}

/// The newest one this agent was shown that `fits`.
pub fn newest(session_dir: &Path, fits: impl Fn(&Shown) -> bool) -> Option<Shown> {
    list(&dir(session_dir)).into_iter().rev().find(fits)
}

/// The last ones of the chat, for whoever asks for one that is not there.
pub fn latest(session_dir: &Path, count: usize) -> String {
    let mut all: Vec<(usize, Shown)> = row(&chat_of(session_dir)).iter().flat_map(|d| list(d).into_iter().enumerate()).collect();
    all.sort_by(|a, b| (&a.1.at, a.0).cmp(&(&b.1.at, b.0)));
    let one = |(_, s): &(usize, Shown)| format!("{}{}{}", s.name, if s.of.is_empty() { String::new() } else { format!(" ({})", s.of) }, if s.after.is_empty() { String::new() } else { format!(", after: {}", s.after) });
    // One whose words came later stands there twice: the later line counts.
    let mut named = std::collections::HashSet::new();
    all.iter().rev().filter(|(_, s)| named.insert(s.name.clone())).take(count).map(one).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use meccha_desk::picture::Picture;

    fn chat(at: &Path) -> PathBuf {
        std::fs::write(at.join("one.jsonl"), "").unwrap();
        at.join("one.files")
    }

    fn picture(seed: u8) -> Picture {
        Picture { w: 60, h: 40, rgb: (0..60 * 40 * 3u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 ^ seed).collect() }
    }

    fn shown(name: &str) -> Shown {
        Shown { name: name.into(), seen: (60, 40), of: "Notes \"Plan\"".into(), after: "Click \"Save\"".into(), words: vec![("Save".into(), [4, 5, 6, 7])], ..Shown::default() }
    }

    #[test]
    fn a_picture_seen_once_can_be_had_later() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        for n in 1..=3u8 {
            keep(&chat, Source::Pixels(picture(n)), shown(&n.to_string()));
        }
        // The same again is no second file.
        keep(&chat, Source::Pixels(picture(3)), shown("4"));
        settled();
        assert_eq!(last_number(&chat), 4);
        assert_eq!(files_of(&dir(&chat)).count(), 3);
        let (had, file) = find(&chat, "2").unwrap().unwrap();
        assert_eq!((had.of.as_str(), had.words[0].1), ("Notes \"Plan\"", [4, 5, 6, 7]));
        assert_eq!(Picture::read(&std::fs::read(file).unwrap()).unwrap(), picture(2), "every pixel");
        assert!(find(&chat, "9").is_none() && latest(&chat, 2).starts_with("4 (Notes"));
    }

    // The helper looked, and its report names what it saw.
    #[test]
    fn an_agent_finds_the_pictures_of_its_helpers_by_number() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        let helper = chat.join("subagents/a1");
        let theirs = root.path().join("screenshot-1.png").display().to_string();
        keep(&chat, Source::Pixels(picture(1)), shown("1"));
        keep(&helper, Source::Pixels(picture(2)), shown("2"));
        keep(&helper, Source::Pixels(picture(3)), shown(&theirs));
        settled();
        let pixels = |from: &Path, name: &str| Picture::read(&std::fs::read(find(from, name).unwrap().unwrap().1).unwrap()).unwrap();
        assert!(pixels(&chat, "2") == picture(2) && pixels(&chat, &theirs) == picture(3));
        assert!(pixels(&helper, "1") == picture(1) && find(&chat, "screenshot-1.png").is_none());
        assert_eq!((chat_of(&helper), last_number(&chat)), (chat.clone(), 2));
        assert_eq!(latest(&chat, 9).matches("Notes").count(), 3);
    }

    // As long as this the answer waits at most, where nothing goes on beside.
    #[test]
    fn what_keeping_takes_is_said() {
        for (w, h) in [(1_280, 800), (3_840, 2_160)] {
            let root = tempfile::tempdir().unwrap();
            let chat = chat(root.path());
            // Even ground with rows of small marks, as programs look.
            let ink = |x: u32, y: u32| y % 24 < 12 && (x * 7 + y / 24 * 13) % 11 < 4;
            let rgb = (0..w * h).flat_map(|i| [if ink(i % w, i / w) { 40 } else { 245 }; 3]).collect();
            let from = std::time::Instant::now();
            keep(&chat, Source::Pixels(Picture { w, h, rgb }), shown("1"));
            settled();
            // Past the test's own capture: the figure stands in a green log too.
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("kept {w}x{h} in {} ms\n", from.elapsed().as_millis()));
            assert!(find(&chat, "1").unwrap().is_ok());
        }
    }

    #[test]
    fn a_file_of_the_browser_is_there_after_the_browser_took_it_away() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        let file = root.path().join("screenshot-1.png");
        std::fs::write(&file, picture(1).png().unwrap()).unwrap();
        let name = file.display().to_string();
        keep(&chat, Source::File(file.clone()), shown(&name));
        settled();
        std::fs::remove_file(&file).unwrap();
        assert!(find(&chat, &name).unwrap().unwrap().1.is_file());
        assert!(find(&chat, "screenshot-1.png").unwrap().is_ok());
        assert_eq!(last_number(&chat), 0);
    }

    // Two pictures of its own and one of its helper; the chat's report shows
    // the first.
    fn chat_with_a_report(project: &Path, name: &str) -> PathBuf {
        let chat = project.join(name).with_extension("files");
        std::fs::create_dir_all(&chat).unwrap();
        std::fs::write(chat.with_extension("jsonl"), "").unwrap();
        for n in 1..=2u8 {
            keep(&chat, Source::Pixels(picture(n)), shown(&n.to_string()));
        }
        keep(&chat.join("subagents/a1"), Source::Pixels(picture(3)), shown("3"));
        settled();
        let shows = find(&chat, "1").unwrap().unwrap().1;
        std::fs::write(chat.with_extension("jsonl"), format!("{{\"text\":\"![The fault]({})\"}}\n", shows.file_name().unwrap().to_string_lossy())).unwrap();
        chat
    }

    #[test]
    fn the_person_deletes_them_and_a_report_keeps_its_own() {
        let root = tempfile::tempdir().unwrap();
        let [one, two] = ["one", "two"].map(|name| chat_with_a_report(&root.path().join("project"), name));
        let had = takes_in(root.path(), Some(&one));
        assert_eq!((had.pictures, had.in_use, had.working), (3, 1, 0));
        let all = takes_in(root.path(), None);
        assert_eq!((all.pictures, all.bytes, all.in_use), (6, had.bytes * 2, 0));

        let gone = forget_in(root.path(), Some(&one));
        assert_eq!((gone.pictures, gone.in_use, gone.working), (2, 1, 0));
        assert_eq!(gone.bytes + takes_in(root.path(), Some(&one)).bytes, had.bytes);
        assert!(find(&one, "1").unwrap().is_ok() && find(&one, "2").unwrap().is_err() && find(&one, "3").unwrap().is_err());
        assert_eq!(last_number(&one), 3, "no number is given twice");
        assert_eq!(takes_in(root.path(), Some(&two)), had, "the other chat has all of its own");
        assert_eq!(forget_in(root.path(), None).pictures, 2);
    }

    #[test]
    fn those_of_a_chat_that_cannot_be_read_stay() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat_with_a_report(&root.path().join("project"), "one");
        std::fs::remove_file(chat.with_extension("jsonl")).unwrap();
        assert_eq!(takes_in(root.path(), Some(&chat)).in_use, 3);
        let gone = forget_in(root.path(), None);
        assert_eq!((gone.pictures, gone.bytes, gone.in_use), (0, 0, 3));
    }

    #[test]
    fn a_chat_that_is_not_saved_keeps_none() {
        let root = tempfile::tempdir().unwrap();
        let chat = root.path().join("two.files");
        keep(&chat, Source::Pixels(picture(1)), shown("1"));
        settled();
        assert!(!dir(&chat).exists());
    }

    #[test]
    fn the_oldest_go_first_and_that_is_said() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        let one = picture(0).png().unwrap().len() as u64;
        let mut takes = HashMap::new();
        for n in 1..=8u8 {
            write(&chat, &Source::Pixels(picture(n)), shown(&n.to_string()), one * 5, &mut takes).unwrap();
        }
        assert!(size_of(&dir(&chat)) <= one * 5 + 200, "{}", size_of(&dir(&chat)));
        assert_eq!(last_number(&chat), 8);
        assert!(find(&chat, "8").unwrap().is_ok());
        let e = find(&chat, "1").unwrap().unwrap_err();
        assert!(e.contains("no longer there") && e.contains("The oldest there is: "), "{e}");
    }

    // A report shows the first picture by the file here, the person put a file
    // of their own beside it.
    #[test]
    fn what_a_report_uses_never_goes_by_itself() {
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        let one = picture(0).png().unwrap().len() as u64;
        let mut takes = HashMap::new();
        let mut see = |n: u8, most: u64| write(&chat, &Source::Pixels(picture(n)), shown(&n.to_string()), most, &mut takes).unwrap();
        see(1, u64::MAX);
        see(2, u64::MAX);
        let file = |n: &str| find(&chat, n).unwrap().map(|(s, _)| s.file);
        let used = file("1").unwrap();
        // Also where the name lies across two pieces of the text.
        std::fs::write(root.path().join("one.jsonl"), format!("{}![Before](pictures/{used})", "x".repeat((1 << 20) - 30))).unwrap();
        std::fs::write(dir(&chat).join("mine.png"), [0; 10]).unwrap();
        for n in 3..=8 {
            see(n, one * 3);
        }
        assert!(file("1").is_ok() && file("2").is_err() && file("8").is_ok());
        assert!(dir(&chat).join("mine.png").is_file());

        assert_eq!(in_use(&chat), Some(HashSet::from([used.clone()])));
        let there = files_of(&dir(&chat)).count();
        assert_eq!(forget(&dir(&chat), &in_use(&chat).unwrap()), there - 2);
        assert!(file("1").is_ok() && file("8").unwrap_err().contains("no longer there") && dir(&chat).join("mine.png").is_file());
        // The numbers go on, and what was seen in the others is gone.
        assert_eq!(last_number(&chat), 8);
        assert_eq!(list(&dir(&chat)).iter().filter(|s| !s.words.is_empty() || !s.of.is_empty()).map(|s| s.file.clone()).collect::<Vec<_>>(), [used]);
        // What cannot be read is no leave to delete.
        assert_eq!(in_use(&root.path().join("three.files")), None);
    }

    #[test]
    fn those_of_a_chat_long_unused_go_and_nothing_else() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        for name in ["old", "new"] {
            std::fs::write(project.join(name).with_extension("jsonl"), "").unwrap();
            let chat = project.join(name).with_extension("files");
            for at in [chat.clone(), chat.join("subagents/a1")] {
                std::fs::create_dir_all(dir(&at)).unwrap();
                std::fs::write(dir(&at).join("1.png"), [0; 10]).unwrap();
                std::fs::write(dir(&at).join(INDEX), serde_json::to_string(&Shown { file: "1.png".into(), ..shown("1") }).unwrap()).unwrap();
            }
            std::fs::write(chat.join("state.json"), "{}").unwrap();
        }
        let day = std::time::Duration::from_secs(86_400);
        let old = std::fs::File::options().write(true).open(project.join("old.jsonl")).unwrap();
        old.set_modified(std::time::SystemTime::now() - day * 31).unwrap();
        assert_eq!(tidy(root.path(), day * 30), 2);
        assert!(!project.join("old.files/pictures/1.png").exists() && !project.join("old.files/subagents/a1/pictures/1.png").exists());
        // The time of its last use is not known: that is not long ago.
        std::fs::remove_file(project.join("new.jsonl")).unwrap();
        assert_eq!(tidy(root.path(), std::time::Duration::ZERO), 0);
        assert!(project.join("old.files/state.json").is_file() && project.join("old.jsonl").is_file());
        assert!(project.join("new.files/pictures/1.png").is_file() && project.join("new.files/subagents/a1/pictures/1.png").is_file());
        assert_eq!(all_of(root.path()).iter().map(|(d, _)| size_of(d)).sum::<u64>(), 20);
    }

    #[test]
    fn they_stay_unless_the_person_chose_otherwise() {
        let of = |computer: serde_json::Value| {
            let app = serde_json::json!({"provider": crate::config::ProviderConfig::default(), "computer": computer});
            let app = serde_json::from_value(app).unwrap();
            (days(&app), limit(&app))
        };
        for nothing in [serde_json::Value::Null, serde_json::json!({}), serde_json::json!({"pictures": "keep", "pictures_limit": null}), serde_json::json!({"pictures": "soon", "pictures_limit": 0})] {
            assert_eq!(of(nothing.clone()), (None, None), "{nothing}");
        }
        assert_eq!(of(serde_json::json!({"pictures": 90, "pictures_limit": 500})), (Some(90), Some(500)));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_persons_account_can_look_into_the_folder() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let chat = chat(root.path());
        keep(&chat, Source::Pixels(picture(1)), shown("1"));
        settled();
        assert_eq!(std::fs::metadata(dir(&chat)).unwrap().permissions().mode() & 0o777, 0o700);
    }
}
