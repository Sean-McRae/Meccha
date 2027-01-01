//! A display without a monitor: the X server Xvfb, where it is installed. It
//! has a bus of its own too, so that a program that is open on the person's
//! screen already does not open its next window there.

use crate::x11::{Manager, X11};
use crate::{nix, which, Desk, Result};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How large it is.
const SIZE: &str = "1600x1000x24";
/// Every program started there carries this, and what it starts as well.
const MARK: &str = "MECCHA_SCREEN";
const FOLDER: &str = "meccha-screen-";

pub(crate) struct Place {
    pub display: String,
    pub cookie: Vec<u8>,
    /// Where its bus listens; none: there is none.
    pub bus: Option<String>,
    mark: String,
    dir: PathBuf,
}

pub(super) struct Screen {
    place: Arc<Place>,
    ends: Option<(Sender<()>, JoinHandle<()>)>,
}

impl Screen {
    pub(super) fn open() -> Result<Screen> {
        sweep();
        let server = which("Xvfb").ok_or("it needs the program Xvfb (package xvfb or xorg-server-xvfb), which is not installed here")?;
        let (ends, ended) = channel();
        let (ready, is_ready) = sync_channel(1);
        // What it starts ends with the thread that started it.
        let keeps = std::thread::Builder::new().name("own screen".into()).spawn(move || keep(&server, |p| ready.send(p).is_ok(), &ended)).map_err(|e| e.to_string())?;
        let place = is_ready.recv().map_err(|_| "it did not start".to_string())??;
        Ok(Screen { place, ends: Some((ends, keeps)) })
    }

    pub(super) fn told(&self) -> String {
        let bare = if self.place.bus.is_none() { " There is no bus here (dbus-daemon), so controls have no names: work by picture." } else { "" };
        let wsl = if std::fs::read_to_string("/proc/sys/kernel/osrelease").is_ok_and(|r| r.to_lowercase().contains("microsoft")) { " It is one of Linux: programs of Windows open on the person's screen, not here." } else { "" };
        format!("It is an X11 display of {} pixels. Browsers and programs made like them have a profile of their own here, without the person's sign-ins.{bare}{wsl}", SIZE.trim_end_matches("x24").replace('x', " by "))
    }

    pub(super) fn lives(&self) -> bool {
        self.ends.as_ref().is_some_and(|e| !e.1.is_finished()) && std::os::unix::net::UnixStream::connect(format!("/tmp/.X11-unix/X{}", self.place.display.trim_start_matches(':'))).is_ok()
    }

    pub(super) fn desk(&self) -> Result<Box<dyn Desk>> {
        Ok(Box::new(X11::own(self.place.clone())?))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Some((ends, keeps)) = self.ends.take() {
            drop(ends);
            let _ = keeps.join();
        }
    }
}

/// Have it run until nobody wants it any more.
fn keep(server: &Path, ready: impl Fn(Result<Arc<Place>>) -> bool, ended: &Receiver<()>) {
    let mut started = Vec::new();
    let begun = begin(server, &mut started);
    let place = begun.as_ref().ok().map(|(p, _)| p.clone());
    let (said, _lock) = match begun {
        Ok((place, lock)) => (Ok(place), Some(lock)),
        Err(e) => (Err(e), None),
    };
    if ready(said) {
        // It is never sent anything: it ends with whoever holds the other end.
        let _ = ended.recv();
    }
    if let Some(place) = &place {
        end(&place.mark);
    }
    // The display last: the programs say goodbye to it.
    for child in started.iter_mut().rev() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(place) = &place {
        let _ = std::fs::remove_dir_all(&place.dir);
    }
}

fn begin(server: &Path, started: &mut Vec<Child>) -> Result<(Arc<Place>, std::fs::File)> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let bad = |what: &'static str| move |e: std::io::Error| format!("{what}: {e}");
    let mark = format!("{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let dir = Path::new("/tmp").join(format!("{FOLDER}{mark}"));
    std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(bad("no folder for it"))?;
    // Held for as long as this process lives.
    let lock = std::fs::File::create(dir.join("lock")).map_err(bad("no folder for it"))?;
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    let mut cookie = vec![0u8; 16];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").map_err(bad("no key for it"))?, &mut cookie).map_err(bad("no key for it"))?;
    let auth = dir.join("key");
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&auth).and_then(|mut f| f.write_all(&xauthority(&cookie))).map_err(bad("no key for it"))?;

    let mut c = Command::new(server);
    c.args(["-displayfd", "1", "-screen", "0", SIZE, "-nolisten", "tcp", "-noreset", "-auth"]).arg(&auth);
    let mut child = with_us(&mut c).stdout(Stdio::piped()).spawn().map_err(bad("Xvfb does not start"))?;
    let out = child.stdout.take();
    started.push(child);
    let (tx, number) = channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = out.map(|o| BufReader::new(o).read_line(&mut line));
        let _ = tx.send(line.trim().parse::<u32>().ok());
    });
    let number = number.recv_timeout(Duration::from_secs(15)).ok().flatten().ok_or("Xvfb does not start here")?;
    let mut place = Place { display: format!(":{number}"), cookie, bus: None, mark, dir };
    place.join_sound();
    if let Some(bus) = which("dbus-daemon") {
        let at = place.dir.join("bus");
        place.bus = Some(format!("unix:path={}", at.display()));
        let mut c = Command::new(bus);
        c.args(["--session", "--nofork", "--nopidfile"]).arg(format!("--address=unix:path={}", at.display()));
        place.settle(&mut c);
        let end = Instant::now() + Duration::from_secs(5);
        match with_us(&mut c).stdout(Stdio::null()).spawn() {
            Ok(child) => started.push(child),
            Err(_) => place.bus = None,
        }
        while place.bus.is_some() && !at.exists() {
            if Instant::now() > end {
                place.bus = None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    Manager::start(&place.display, &place.cookie)?;
    Ok((Arc::new(place), lock))
}

/// Ends when the thread that starts it does, also when Meccha is killed, and
/// hears nothing of a Ctrl+C in Meccha's terminal.
fn with_us(c: &mut Command) -> &mut Command {
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    c.process_group(0).stdin(Stdio::null()).stderr(Stdio::null())
}

/// A file as X programs look for the key of a display in: for any.
fn xauthority(cookie: &[u8]) -> Vec<u8> {
    let mut out = vec![0xff, 0xff];
    for part in [&b""[..], b"", b"MIT-MAGIC-COOKIE-1", cookie] {
        out.extend((part.len() as u16).to_be_bytes());
        out.extend(part);
    }
    out
}

impl Place {
    /// What is played there is heard as from any other program.
    fn join_sound(&self) {
        let Some(theirs) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) else { return };
        for name in ["pulse", "pipewire-0"] {
            if theirs.join(name).exists() {
                let _ = std::os::unix::fs::symlink(theirs.join(name), self.dir.join(name));
            }
        }
    }

    /// Have a program belong to this screen and to no other.
    fn settle(&self, c: &mut Command) {
        for theirs in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "WINDOWID", "SESSION_MANAGER", "DESKTOP_STARTUP_ID", "XDG_ACTIVATION_TOKEN", "AT_SPI_BUS_ADDRESS", "GTK_IM_MODULE", "QT_IM_MODULE", "XMODIFIERS", "SDL_VIDEODRIVER"] {
            c.env_remove(theirs);
        }
        c.envs([("GDK_BACKEND", "x11"), ("QT_QPA_PLATFORM", "xcb"), ("MOZ_ENABLE_WAYLAND", "0"), ("ELECTRON_OZONE_PLATFORM_HINT", "x11"), ("XDG_SESSION_TYPE", "x11")]);
        c.env("DISPLAY", &self.display).env("XAUTHORITY", self.dir.join("key")).env("XDG_RUNTIME_DIR", &self.dir);
        c.env("DBUS_SESSION_BUS_ADDRESS", self.bus.as_deref().unwrap_or("disabled:")).env(MARK, &self.mark);
    }

    pub(crate) fn open(&self, name: &str, args: &[String]) -> Result<()> {
        let fit = |program: &Path, c: &mut Command| {
            self.settle(c);
            // With the person's profile it would only tell the one that runs
            // on their screen to open another window.
            let said = |flag: &str| args.iter().any(|a| a.starts_with(flag));
            let own = self.dir.join("profiles").join(program.file_name().unwrap_or_default());
            if nix::chromes(program) && !said("--user-data-dir") {
                c.arg(format!("--user-data-dir={}", own.display())).args(["--no-first-run", "--no-default-browser-check", "--password-store=basic"]);
            } else if nix::geckos(program) && !said("--profile") && !said("-P") && std::fs::create_dir_all(&own).is_ok() {
                c.arg("--profile").arg(own);
            }
        };
        nix::open_on(name, args, Some(&fit))
    }
}

/// The processes that carry this mark.
fn marked(mark: &str) -> Vec<libc::pid_t> {
    let (me, mark) = (std::process::id().to_string(), format!("{MARK}={mark}"));
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    all.filter(|pid| *pid != me && pid.bytes().all(|b| b.is_ascii_digit()) && std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|e| e.split(|b| *b == 0).any(|v| v == mark.as_bytes()))).filter_map(|pid| pid.parse().ok()).collect()
}

/// End what was started on a screen: asked first, then not asked.
fn end(mark: &str) {
    for (signal, patience) in [(libc::SIGTERM, 1_500), (libc::SIGKILL, 1_000)] {
        let until = Instant::now() + Duration::from_millis(patience);
        let mut told: Vec<libc::pid_t> = Vec::new();
        loop {
            let left = marked(mark);
            if left.is_empty() {
                return;
            }
            for pid in left {
                // Once: some take a second one for impatience.
                if !told.contains(&pid) || signal == libc::SIGKILL {
                    told.push(pid);
                    unsafe { libc::kill(pid, signal) };
                }
            }
            if Instant::now() > until {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// What a Meccha that was killed left behind: its display went with it, a
/// program without a window may not have.
fn sweep() {
    for e in std::fs::read_dir("/tmp").into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(mark) = name.strip_prefix(FOLDER) else { continue };
        let Ok(lock) = std::fs::File::open(e.path().join("lock")) else { continue };
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            end(mark);
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_written_as_x_programs_read_it() {
        let file = xauthority(&[7; 16]);
        assert_eq!(&file[..8], &[0xff, 0xff, 0, 0, 0, 0, 0, 18]);
        assert_eq!((&file[8..26], &file[26..28], file.len()), (&b"MIT-MAGIC-COOKIE-1"[..], &[0, 16][..], 44));
    }

    #[test]
    fn only_what_carries_the_mark_is_ended() {
        let sleeps = |mark: &str| Command::new("sleep").arg("60").env(MARK, mark).spawn().unwrap();
        let (mut ours, mut other) = (sleeps("test-a"), sleeps("test-ab"));
        // Until it is the program itself.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(marked("test-a"), [ours.id() as libc::pid_t]);
        let waits = std::thread::spawn(move || ours.wait());
        end("test-a");
        assert!(!waits.join().unwrap().unwrap().success());
        assert!(other.try_wait().unwrap().is_none());
        let _ = other.kill();
        let _ = other.wait();
    }
}
