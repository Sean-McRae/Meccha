use super::{Echo, Look};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::{Child, Command};

/// The end of what a program wrote to its terminal; no question is longer.
const KEPT: usize = 16 << 10;

#[derive(Default)]
struct Written {
    end: Vec<u8>,
    count: u64,
}

pub struct Keyboard {
    ours: File,
    written: Arc<Mutex<Written>>,
}

/// What a line typed at the terminal behind `fd` would look like.
pub fn echo(fd: RawFd) -> Echo {
    // SAFETY: a termios of our own, filled by the call.
    let mut modes: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut modes) } != 0 {
        return Echo::Unsure;
    }
    match (modes.c_lflag & libc::ECHO != 0, modes.c_lflag & libc::ICANON != 0) {
        (true, _) => Echo::On,
        (false, true) => Echo::Off,
        (false, false) => Echo::Unsure,
    }
}

/// Both ends of a new terminal: ours, and the one a program gets.
fn terminal() -> io::Result<(File, File)> {
    let (mut ours, mut theirs) = (-1, -1);
    // SAFETY: a size of our own; all numbers are allowed in it.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    (size.ws_row, size.ws_col) = (40, 120);
    // SAFETY: places for two descriptors, and the size.
    if unsafe { libc::openpty(&mut ours, &mut theirs, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: two descriptors that were just opened and belong to no one.
    let ends = unsafe { [OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs)] };
    for end in &ends {
        // SAFETY: a mark on an open descriptor.
        unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let [ours, theirs] = ends;
    Ok((ours.into(), theirs.into()))
}

/// Start `argv` in a group of its own with a keyboard, its output piped.
/// `set` adds what else it needs.
pub fn spawn(argv: &[String], set: impl FnOnce(&mut Command)) -> io::Result<(Child, Keyboard)> {
    let (ours, theirs) = terminal()?;
    let mut command = Command::from(crate::shell::command(argv));
    set(&mut command);
    command.stdin(Stdio::from(theirs)).stdout(Stdio::piped()).stderr(Stdio::piped());
    // SAFETY: all three are async-signal-safe. Standard input is in place.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            // The terminal goes with the command; what it leaves running in
            // the background stays.
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            Ok(())
        });
    }
    let child = command.spawn()?;
    let written: Arc<Mutex<Written>> = Default::default();
    let (mut from, to) = (ours.try_clone()?, written.clone());
    std::thread::Builder::new().name("meccha-keyboard".into()).spawn(move || {
        let mut part = [0; 4096];
        // It ends when the last program that has the terminal does.
        while let Ok(n @ 1..) = from.read(&mut part) {
            let mut to = to.lock().unwrap_or_else(|p| p.into_inner());
            to.count += n as u64;
            to.end.extend_from_slice(&part[..n]);
            let over = to.end.len().saturating_sub(KEPT);
            to.end.drain(..over);
        }
    })?;
    Ok((child, Keyboard { ours, written }))
}

impl Keyboard {
    pub fn look(&self) -> Look {
        let written = self.written.lock().unwrap_or_else(|p| p.into_inner());
        let row = written.end.rsplit(|b| *b == b'\n').next().unwrap_or_default();
        Look { echo: echo(self.ours.as_raw_fd()), row: String::from_utf8_lossy(row).into_owned(), at: written.count }
    }

    /// Type `keys`, as a terminal sends them.
    pub fn press(&self, keys: &str) -> io::Result<()> {
        (&self.ours).write_all(keys.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn a_program_asks_at_the_terminal_and_prints_through_its_pipes() {
        let script = "stty -echo; printf 'Password: ' > /dev/tty; read -r p; stty echo; printf '\\n' > /dev/tty; echo \"${#p}\"; echo no >&2";
        let (child, keyboard) = spawn(&["sh".into(), "-c".into(), script.into()], |_| {}).unwrap();
        let asked = loop {
            let look = keyboard.look();
            if look.row == "Password: " && look.echo == Echo::Off {
                break look;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        keyboard.press("five5\r").unwrap();
        let done = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output()).await.unwrap().unwrap();
        assert_eq!((done.stdout.as_slice(), done.stderr.as_slice()), (&b"5\n"[..], &b"no\n"[..]));
        // What it wrote there may be read a moment after it ended.
        while keyboard.look().at == asked.at {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(keyboard.look().row, "", "the password was not shown");
    }
}
