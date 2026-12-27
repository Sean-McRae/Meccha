use super::Caller;
use std::io;
use std::path::Path;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// A client's end for code that waits: reads and writes with timeouts.
pub type BlockingStream = std::os::unix::net::UnixStream;
pub type ReadHalf = OwnedReadHalf;
pub type WriteHalf = OwnedWriteHalf;

pub fn connect_blocking(path: &Path) -> io::Result<BlockingStream> {
    BlockingStream::connect(path)
}

pub struct Stream(tokio::net::UnixStream);

impl Stream {
    pub async fn connect(path: &Path) -> io::Result<Self> {
        Ok(Self(tokio::net::UnixStream::connect(path).await?))
    }

    pub fn into_split(self) -> (ReadHalf, WriteHalf) {
        self.0.into_split()
    }

    pub fn caller(&self) -> Caller {
        let Ok(cred) = self.0.peer_cred() else { return Caller::default() };
        // SAFETY: getuid has no failure mode.
        Caller { uid: Some(cred.uid()), pid: cred.pid(), same_user: cred.uid() == unsafe { libc::getuid() } }
    }
}

pub struct Listener(tokio::net::UnixListener);

impl Listener {
    /// Listen at `path`, which must be free, for this user only.
    pub fn bind(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let listener = tokio::net::UnixListener::bind(path)?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(Self(listener))
    }

    pub async fn accept(&mut self) -> io::Result<Stream> {
        Ok(Stream(self.0.accept().await?.0))
    }
}

/// Longest path a socket can have here.
pub const LONGEST_PATH: usize = 99;
