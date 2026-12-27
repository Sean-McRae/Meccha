use super::Caller;
use crate::fs::Descriptor;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle as _, RawHandle};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_BUSY};
use windows_sys::Win32::System::Pipes::{GetNamedPipeClientProcessId, PeekNamedPipe};

const PREFIX: &str = r"\\.\pipe\meccha-";
/// How long a client waits for a server that is between two connections.
const BUSY: Duration = Duration::from_secs(5);

/// The pipe that the file at `path` names. The file is in the user's own
/// folder, so what it says was written by the daemon.
fn pipe_at(path: &Path) -> io::Result<String> {
    let name = std::fs::read_to_string(path)?;
    let name = name.trim();
    if !name.starts_with(PREFIX) || name[PREFIX.len()..].contains(['\\', '/']) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} names no pipe of Meccha's", path.display())));
    }
    Ok(name.to_string())
}

/// `ERROR_FILE_NOT_FOUND` on the pipe means what a refused connection does on
/// a socket: the file is a leftover.
fn nobody_there(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::NotFound {
        return io::Error::new(io::ErrorKind::ConnectionRefused, "nothing is listening");
    }
    err
}

fn is_busy(err: &io::Error) -> bool {
    err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
}

/// A client's end for code that waits: reads and writes with timeouts.
pub struct BlockingStream {
    pipe: std::fs::File,
    read_timeout: std::cell::Cell<Option<Duration>>,
}

pub fn connect_blocking(path: &Path) -> io::Result<BlockingStream> {
    let name = pipe_at(path)?;
    let started = Instant::now();
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(&name) {
            Ok(pipe) => return Ok(BlockingStream { pipe, read_timeout: None.into() }),
            Err(err) if is_busy(&err) && started.elapsed() < BUSY => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => return Err(nobody_there(err)),
        }
    }
}

impl BlockingStream {
    pub fn set_read_timeout(&self, most: Option<Duration>) -> io::Result<()> {
        self.read_timeout.set(most);
        Ok(())
    }

    /// A pipe takes up to 64 KiB at once, into its buffer; what is longer
    /// waits for the other end to read.
    pub fn set_write_timeout(&self, _most: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
}

impl Read for BlockingStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let started = Instant::now();
        let mut pause = Duration::from_micros(200);
        while let Some(most) = self.read_timeout.get() {
            let mut waiting = 0u32;
            // SAFETY: an open pipe; only the count is asked for.
            let ok = unsafe { PeekNamedPipe(self.pipe.as_raw_handle(), std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut waiting, std::ptr::null_mut()) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                return if err.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) { Ok(0) } else { Err(err) };
            }
            if waiting > 0 {
                break;
            }
            if started.elapsed() >= most {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        }
        self.pipe.read(buf)
    }
}

impl Write for BlockingStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pipe.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Either end of a connection.
pub enum Stream {
    Client(NamedPipeClient),
    Server(NamedPipeServer),
}

pub type ReadHalf = tokio::io::ReadHalf<Stream>;
pub type WriteHalf = tokio::io::WriteHalf<Stream>;

macro_rules! either {
    ($stream:expr, $pipe:ident => $body:expr) => {
        match $stream {
            Stream::Client($pipe) => $body,
            Stream::Server($pipe) => $body,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match either!(self.get_mut(), pipe => Pin::new(pipe).poll_read(cx, buf)) {
            // The other end closed: the end of what there is to read.
            Poll::Ready(Err(err)) if err.kind() == io::ErrorKind::BrokenPipe => Poll::Ready(Ok(())),
            other => other,
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        either!(self.get_mut(), pipe => Pin::new(pipe).poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self.get_mut(), pipe => Pin::new(pipe).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        either!(self.get_mut(), pipe => Pin::new(pipe).poll_shutdown(cx))
    }
}

impl Stream {
    pub async fn connect(path: &Path) -> io::Result<Self> {
        let name = pipe_at(path)?;
        let started = Instant::now();
        loop {
            match ClientOptions::new().open(&name) {
                Ok(pipe) => return Ok(Self::Client(pipe)),
                Err(err) if is_busy(&err) && started.elapsed() < BUSY => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(err) => return Err(nobody_there(err)),
            }
        }
    }

    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        tokio::io::split(self)
    }

    fn handle(&self) -> RawHandle {
        either!(self, pipe => pipe.as_raw_handle())
    }

    /// The client of a server's end.
    pub fn caller(&self) -> Caller {
        let mut pid = 0u32;
        // SAFETY: an open pipe and a place for the answer.
        if unsafe { GetNamedPipeClientProcessId(self.handle(), &mut pid) } == 0 || pid == 0 {
            return Caller::default();
        }
        let user = crate::proc::user(pid as i32);
        Caller { uid: None, pid: Some(pid as i32), same_user: user.is_some() && user.as_deref() == crate::fs::user_sid() }
    }
}

pub struct Listener {
    name: String,
    /// The end the next client reaches: there is always one.
    next: NamedPipeServer,
}

fn server(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let descriptor = Descriptor::private(false)?;
    let mut attributes = descriptor.attributes();
    let mut options = ServerOptions::new();
    // SAFETY: the attributes and their descriptor outlive the call.
    unsafe { options.first_pipe_instance(first).reject_remote_clients(true).create_with_security_attributes_raw(name, (&raw mut attributes).cast()) }
}

impl Listener {
    /// Listen at `path`, which must be free, for this user only.
    pub fn bind(path: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // A name nobody can have taken before: this process is alive, and
        // the clock and the counter tell its listeners apart.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let name = format!("{PREFIX}{}-{now:x}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let next = server(&name, true)?;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(name.as_bytes())?;
        crate::fs::make_private(path);
        Ok(Self { name, next })
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        self.next.connect().await?;
        let next = server(&self.name, false)?;
        Ok(Stream::Server(std::mem::replace(&mut self.next, next)))
    }
}

/// Longest path the file that names the pipe can have here: no limit of its
/// own.
pub const LONGEST_PATH: usize = usize::MAX;
