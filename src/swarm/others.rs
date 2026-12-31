//! Several chats of the app, a terminal and the daemon are programs of their
//! own and may ask the same server. Each request that is out holds the lock
//! of one small file, so every one of them can count what the others have
//! out. The system lets go of the lock when a program ends, however it ends.

use std::fs::{File, OpenOptions};
use std::path::PathBuf;

/// More than this at once no server that is counted for does.
const PLACES: usize = 16;

pub(super) struct Others {
    /// `<config dir>/at-work/<server>-`
    files: String,
}

impl Others {
    pub(super) fn at(base_url: &str) -> Others {
        let dir: PathBuf = crate::config::config_dir().join("at-work");
        Others { files: dir.join(format!("{}-", crate::models::probe::fnv1a(base_url))).to_string_lossy().into_owned() }
    }

    fn open(&self, n: usize, create: bool) -> Option<File> {
        OpenOptions::new().write(true).create(create).truncate(false).open(format!("{}{n}", self.files)).ok()
    }

    /// One more is out, until the file is closed.
    pub(super) fn takes(&self) -> Option<File> {
        if let Some(dir) = std::path::Path::new(&self.files).parent().filter(|dir| !dir.is_dir()) {
            std::fs::create_dir_all(dir).ok()?;
        }
        (0..PLACES).filter_map(|n| self.open(n, true)).find(|file| meccha_sys::fs::try_lock(file).is_ok())
    }

    /// How many are out, those of this program included.
    pub(super) fn out(&self) -> usize {
        let taken = |file: File| meccha_sys::fs::try_lock(&file).is_err_and(|err| crate::sessions::held::taken(&err));
        (0..PLACES).filter_map(|n| self.open(n, false)).map(taken).filter(|taken| *taken).count()
    }
}
