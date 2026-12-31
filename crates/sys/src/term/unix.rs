use super::{Ready, Stream};
use std::io;

/// The keyboard's settings.
#[derive(Clone, Copy)]
pub struct Mode(libc::termios);

/// The keyboard's settings now. `None` without a terminal.
pub fn mode() -> Option<Mode> {
    // SAFETY: plain data that tcgetattr fills.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    (unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } == 0).then_some(Mode(termios))
}

impl Mode {
    /// Apply these settings. False when the terminal refused them.
    pub fn set(&self) -> bool {
        // SAFETY: a valid termios.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) == 0 }
    }

    /// Every key as it comes, Ctrl+C (0x03) and Esc (0x1b) included.
    pub fn raw(mut self) -> Self {
        self.0.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN);
        self.0.c_iflag &= !(libc::IXON | libc::ICRNL);
        self.at_once()
    }

    /// Keys come one by one and unseen, Enter as a line's end; Ctrl+C still
    /// interrupts.
    pub fn listening(mut self) -> Self {
        self.0.c_lflag &= !(libc::ICANON | libc::ECHO);
        self.at_once()
    }

    fn at_once(mut self) -> Self {
        self.0.c_cc[libc::VMIN] = 1;
        self.0.c_cc[libc::VTIME] = 0;
        self
    }

    /// Keys are unseen and kept as typed, for whoever reads them next.
    pub fn quiet(mut self) -> Self {
        self.0.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON);
        self.0.c_iflag &= !libc::ICRNL;
        self
    }

    /// As a program that reads lines expects it.
    pub fn echoing(mut self) -> Self {
        self.0.c_lflag |= libc::ECHO | libc::ICANON;
        self.0.c_iflag |= libc::ICRNL;
        self
    }

    /// As a shell leaves it.
    pub fn cooked(mut self) -> Self {
        self.0.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN;
        self.0.c_iflag |= libc::IXON | libc::ICRNL;
        self
    }

    pub fn echoes(&self) -> bool {
        self.0.c_lflag & libc::ECHO != 0
    }
}

/// Forget keys typed and not read.
pub fn flush_input() {
    // SAFETY: takes no pointers.
    unsafe { libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH) };
}

fn poll(timeout_ms: i32) -> io::Result<Ready> {
    let mut fd = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    match unsafe { libc::poll(&mut fd, 1, timeout_ms) } {
        0 => Ok(Ready::No),
        n if n > 0 && fd.revents & libc::POLLIN != 0 => Ok(Ready::Yes),
        n if n > 0 => Ok(Ready::Closed),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Wait up to `timeout_ms` (negative: for ever) for input.
pub fn wait(timeout_ms: i32) -> Ready {
    loop {
        match poll(timeout_ms) {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Ready::Closed,
            Ok(ready) => return ready,
        }
    }
}

/// [`wait`] that also ends, with [`Ready::No`], when the window changes its
/// size.
pub fn wait_or_resize(timeout_ms: i32) -> Ready {
    poll(timeout_ms).unwrap_or(Ready::No)
}

/// Read what was typed, waiting when there is nothing. 0 at the end.
pub fn read(buf: &mut [u8]) -> usize {
    loop {
        // SAFETY: a buffer of the length given.
        let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return n.max(0) as usize;
    }
}

fn size_of(fd: libc::c_int) -> Option<(usize, usize)> {
    // SAFETY: plain data that the ioctl fills.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    (unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0).then_some((ws.ws_col as usize, ws.ws_row as usize))
}

/// Columns and rows of the terminal behind a stream; the rows can be 0 on
/// lines that do not know them.
pub fn size(stream: Stream) -> Option<(usize, usize)> {
    size_of(match stream {
        Stream::In => libc::STDIN_FILENO,
        Stream::Out => libc::STDOUT_FILENO,
        Stream::Err => libc::STDERR_FILENO,
    })
}

/// A program in the terminal behind `fd` reads a line and does not show it:
/// a password. (An editor of its own shows nothing by itself either, but
/// reads key by key.)
pub fn reads_unseen(fd: std::os::unix::io::RawFd) -> bool {
    // SAFETY: a termios of our own, filled by the call.
    let mut modes: libc::termios = unsafe { std::mem::zeroed() };
    let known = unsafe { libc::tcgetattr(fd, &mut modes) } == 0;
    known && modes.c_lflag & libc::ECHO == 0 && modes.c_lflag & libc::ICANON != 0
}

/// [`size`] of the terminal this program was started from, with every
/// stream sent elsewhere.
pub fn size_of_console() -> Option<(usize, usize)> {
    use std::os::unix::io::AsRawFd as _;
    size_of(std::fs::File::open("/dev/tty").ok()?.as_raw_fd())
}

/// Whether this process may use its terminal: false for a job the shell put
/// in the background (`mech -p … &`). True without a terminal.
pub fn in_foreground() -> bool {
    // SAFETY: calls that take and return numbers.
    let front = [libc::STDIN_FILENO, libc::STDERR_FILENO, libc::STDOUT_FILENO].into_iter().map(|fd| unsafe { libc::tcgetpgrp(fd) }).find(|pgrp| *pgrp > 0);
    front.is_none_or(|pgrp| pgrp == unsafe { libc::getpgrp() })
}

/// Whether a shell with job control can bring this program back after it
/// stops: its process group owns the terminal, and its parent (the shell)
/// sits in another group of the same session. Stopping otherwise would
/// leave nobody to send `fg`.
pub fn can_suspend() -> bool {
    // SAFETY: calls that take and return numbers.
    unsafe {
        let group = libc::getpgrp();
        let parent = libc::getppid();
        libc::tcgetpgrp(libc::STDIN_FILENO) == group && libc::getpgid(parent) != group && libc::getsid(parent) == libc::getsid(0)
    }
}

/// Stop the whole process group, once, and return when it runs again. The
/// group's signal reaches this process on any thread, maybe after this one
/// has run on (writing the frame and raw mode meant for after `fg`), so
/// this process ignores that one and stops by a signal raised on this
/// thread, which takes effect before the next instruction. Two stops would
/// make `fg` stop again at once.
pub fn suspend() {
    // SAFETY: async-signal-safe calls without pointers.
    unsafe {
        let before = libc::signal(libc::SIGTSTP, libc::SIG_IGN);
        libc::kill(0, libc::SIGTSTP);
        libc::signal(libc::SIGTSTP, if before == libc::SIG_ERR { libc::SIG_DFL } else { before });
        libc::raise(libc::SIGTSTP);
    }
}

/// Make the terminal show what this program writes. Nothing to do here.
pub fn prepare_output() {}

/// Undo [`prepare_output`].
pub fn restore_output() {}

/// Why keys cannot be read one by one here, when they cannot.
pub fn unusable() -> Option<&'static str> {
    None
}

/// End quietly when the reader of the output is gone (`… | head`), as
/// programs do unless they ask otherwise.
pub fn die_on_broken_pipe() {
    // SAFETY: restores the default handler.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
}

/// When the output goes into a pipe, call `gone` once its reader leaves.
pub fn when_reader_leaves(gone: fn()) {
    // SAFETY: plain data that fstat fills.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    let is_pipe = unsafe { libc::fstat(libc::STDOUT_FILENO, &mut stat) } == 0 && stat.st_mode & libc::S_IFMT == libc::S_IFIFO;
    if !is_pipe {
        return;
    }
    std::thread::spawn(move || loop {
        // No events asked for: only an error (no reader left) wakes it.
        let mut fd = libc::pollfd { fd: libc::STDOUT_FILENO, events: 0, revents: 0 };
        // SAFETY: one valid pollfd.
        let ready = unsafe { libc::poll(&mut fd, 1, -1) };
        if ready > 0 {
            if fd.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
                gone();
            }
            return;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    });
}

/// Standard input and output for a program that is led over them, taken out
/// of everybody else's reach: whatever else reads finds nothing, whatever
/// else prints (a library, a command that was started) goes to standard error.
pub fn take_streams() -> io::Result<(std::fs::File, std::fs::File)> {
    use std::os::unix::io::{AsRawFd as _, FromRawFd as _};
    let own = |fd| {
        // SAFETY: takes and returns numbers; the new one is nobody else's.
        let own = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if own < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { std::fs::File::from_raw_fd(own) }) }
    };
    let (input, output) = (own(libc::STDIN_FILENO)?, own(libc::STDOUT_FILENO)?);
    let nothing = std::fs::OpenOptions::new().read(true).write(true).open("/dev/null")?;
    // SAFETY: open descriptors of this process.
    unsafe {
        if libc::dup2(nothing.as_raw_fd(), libc::STDIN_FILENO) < 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) < 0 && libc::dup2(nothing.as_raw_fd(), libc::STDOUT_FILENO) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok((input, output))
}

/// Text a program printed. Programs here print UTF-8.
pub fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Bytes to standard output now, past what is buffered.
pub fn write(bytes: &[u8]) {
    let mut done = 0;
    while done < bytes.len() {
        // SAFETY: a buffer with its length.
        let n = unsafe { libc::write(libc::STDOUT_FILENO, bytes[done..].as_ptr().cast(), bytes.len() - done) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        done += n as usize;
    }
}
