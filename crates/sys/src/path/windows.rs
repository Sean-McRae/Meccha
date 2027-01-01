use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

/// The real path of something that exists: every link followed, short names
/// (`PROGRA~1`) and letters as they are on the disk, and without the `\\?\`
/// that many programs do not understand.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    if is_foreign(path.as_ref()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "a folder of another computer"));
    }
    Ok(simple(std::fs::canonicalize(path)?))
}

/// Whether merely looking at a path would reach another computer: Windows
/// logs in to `\\server\share` with the user's name and password hash, for
/// whoever wrote the path. The server the work is on, and WSL, are not.
pub fn is_foreign(path: &Path) -> bool {
    let server = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::UNC(server, _) | Prefix::VerbatimUNC(server, _) => Some(server.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        },
        _ => None,
    };
    let Some(there) = server(path) else { return false };
    !matches!(there.as_str(), "localhost" | "wsl.localhost" | "wsl$") && std::env::current_dir().ok().and_then(|here| server(&here)) != Some(there)
}

/// `\\?\C:\a` as `C:\a` and `\\?\UNC\server\share` as `\\server\share`,
/// unless only the long form can name the file.
fn simple(path: PathBuf) -> PathBuf {
    let mut parts = path.components();
    let start = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(drive) => format!("{}:\\", (drive as char).to_ascii_uppercase()),
            Prefix::VerbatimUNC(server, share) => format!("\\\\{}\\{}\\", server.to_string_lossy(), share.to_string_lossy()),
            _ => return path,
        },
        _ => return path,
    };
    let mut out = PathBuf::from(start);
    for part in parts {
        if let Component::Normal(name) = part {
            if !is_plain(&name.to_string_lossy()) {
                return path;
            }
            out.push(name);
        }
    }
    if out.as_os_str().len() >= 260 {
        return path;
    }
    out
}

/// Windows takes the name for a file, and as it is written.
fn is_plain(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    !device && !name.ends_with(['.', ' ']) && !name.contains(['/', ':'])
}

/// A path as someone wrote it, also the way Git Bash writes them:
/// `/c/Users/me` is `C:\Users\me`, and `/tmp` is the temporary folder.
pub fn native(raw: &str) -> PathBuf {
    let Some(rest) = raw.strip_prefix('/') else { return PathBuf::from(raw) };
    let (first, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let base = match first.as_bytes() {
        [drive] if drive.is_ascii_alphabetic() => PathBuf::from(format!("{}:\\", drive.to_ascii_uppercase() as char)),
        b"tmp" => std::env::temp_dir(),
        b"dev" if rest == "null" => return PathBuf::from(r"\\.\NUL"),
        // Known to Git Bash alone; no program could open them.
        b"dev" | b"proc" => PathBuf::from(format!(r"\\.\{first}\")),
        b"cygdrive" => return native(&format!("/{rest}")),
        b"usr" | b"etc" | b"bin" | b"lib" | b"mingw64" | b"opt" | b"var" | b"home" => match crate::win::git_folder() {
            // Git Bash's own folders.
            Some(git) if matches!(first, "bin" | "lib") => git.join("usr").join(first),
            Some(git) => git.join(first),
            None => return PathBuf::from(raw),
        },
        _ => return PathBuf::from(raw),
    };
    rest.split('/').filter(|part| !part.is_empty()).fold(base, |path, part| path.join(part))
}

/// The spelling of a path that decides which file it is. Windows ignores
/// capitals, dots and spaces at a name's end, and what follows a colon
/// (`a.txt::$DATA` is `a.txt`), and gives files a second, short name; the
/// part of the path that exists is spelled as it is on the disk.
pub fn settled(path: PathBuf) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                let name = name.split(':').next().unwrap_or("").trim_end_matches(['.', ' ']);
                plain.push(if name.is_empty() { "_" } else { name });
            }
            other => plain.push(other.as_os_str()),
        }
    }
    for above in plain.ancestors() {
        if let Ok(real) = canonicalize(above) {
            return match plain.strip_prefix(above) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    plain
}

/// A path as text that a shell command and a program both take: Windows
/// programs accept `/`, while Bash drops an unquoted `\`.
pub fn shown(path: impl AsRef<Path>) -> String {
    let text = path.as_ref().to_string_lossy();
    // The long form (`\\?\`) exists only with backslashes.
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        return text.into_owned();
    }
    text.replace('\\', "/")
}

/// Whether text names a place by itself, not from the current folder.
pub fn is_rooted(text: &str) -> bool {
    text.starts_with(['/', '\\']) || matches!(text.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
}

pub fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// Capital and small letters name the same file.
pub const ANY_CASE: bool = true;

/// Directories every program may write temporary files to.
pub fn temp_dirs() -> Vec<PathBuf> {
    let temp = std::env::temp_dir();
    // The variable may hold the folder's short name.
    let real = canonicalize(&temp).unwrap_or_else(|_| temp.clone());
    if real == temp {
        vec![temp]
    } else {
        vec![real, temp]
    }
}

/// Endings a program's file can have: `PATHEXT`, and none for a name
/// that has its own.
pub fn program_endings() -> Vec<String> {
    let list = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    std::iter::once(String::new()).chain(list.split(';').filter(|e| !e.is_empty()).map(str::to_ascii_lowercase)).collect()
}

/// The names in a folder of programs, small. A `PATH` of Windows has some
/// fifty folders and a program a dozen endings: asked for one by one, each
/// program that is not there cost 70 ms, and a list of them seconds.
pub(super) struct Held(Option<std::sync::Arc<Listing>>);

struct Listing {
    /// When the folder last changed, as it says itself.
    changed: Option<std::time::SystemTime>,
    listed: std::time::Instant,
    /// That was a while before. The clock of a disk has steps: what comes in
    /// the same step as the list leaves the folder's time as it was.
    settled: bool,
    /// `None`: it does not say.
    names: Option<std::collections::HashSet<String>>,
}

/// So long nothing is asked again.
const FRESH: std::time::Duration = std::time::Duration::from_millis(200);
/// A disk that does not note when a folder changes is read anew after this.
const LISTED_FOR: std::time::Duration = std::time::Duration::from_secs(20);
/// Longer than such a step, also on a memory stick.
const STEP: std::time::Duration = std::time::Duration::from_secs(3);

impl Held {
    pub(super) fn of(dir: &Path) -> Held {
        type Known = std::collections::HashMap<PathBuf, (std::time::Instant, std::sync::Arc<Listing>)>;
        static KNOWN: std::sync::Mutex<Option<Known>> = std::sync::Mutex::new(None);
        // Another folder tomorrow.
        if !dir.is_absolute() {
            return Held(None);
        }
        let known = || KNOWN.lock().unwrap_or_else(|p| p.into_inner());
        let before = known().get_or_insert_with(Known::new).get(dir).cloned();
        if let Some((asked, listing)) = &before {
            if asked.elapsed() < FRESH {
                return Held(Some(listing.clone()));
            }
        }
        // Not under the lock: a folder on a slow drive holds up nobody else.
        let changed = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
        let same = before.map(|(_, listing)| listing).filter(|l| l.changed == changed && l.settled && l.listed.elapsed() < LISTED_FOR);
        let listing = same.unwrap_or_else(|| {
            // A folder that is not there has no time at all.
            let settled = changed.is_none_or(|at| at.elapsed().is_ok_and(|ago| ago > STEP));
            let names = match std::fs::read_dir(dir) {
                Ok(all) => Some(all.flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Default::default()),
                Err(_) => None,
            };
            std::sync::Arc::new(Listing { changed, listed: std::time::Instant::now(), settled, names })
        });
        known().get_or_insert_with(Known::new).insert(dir.to_path_buf(), (std::time::Instant::now(), listing.clone()));
        Held(Some(listing))
    }

    pub(super) fn may_hold(&self, file: &str) -> bool {
        self.0.as_ref().and_then(|l| l.names.as_ref()).is_none_or(|names| names.contains(&file.to_lowercase()))
    }
}

/// Windows can start it: `npm` beside `npm.cmd` is a script for bash.
pub(super) fn is_program(path: &Path) -> bool {
    let ending = path.extension().map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()));
    ending.is_some_and(|e| program_endings().contains(&e)) && path.is_file() && !is_shop_window(path)
}

/// `python.exe` on a Windows without Python: it only opens the Store.
fn is_shop_window(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
    const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
    if !path.parent().is_some_and(|dir| dir.ends_with("WindowsApps")) {
        return false;
    }
    let Ok(file) = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(path) else { return false };
    let mut data = vec![0u8; 16 * 1024];
    let mut len = 0;
    // SAFETY: an open file and a buffer of the length given.
    let read = unsafe {
        windows_sys::Win32::System::IO::DeviceIoControl(file.as_raw_handle(), FSCTL_GET_REPARSE_POINT, std::ptr::null(), 0, data.as_mut_ptr().cast(), data.len() as u32, &mut len, std::ptr::null_mut())
    };
    let target: String = data[..len as usize].iter().filter(|b| **b != 0).map(|b| *b as char).collect();
    read != 0 && target.contains("AppInstallerPythonRedirector")
}

/// Where the system keeps programs and what they read: not somewhere a
/// person's own files are.
pub fn program_dirs() -> Vec<PathBuf> {
    let known = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
    known.chain(crate::win::git_folder()).chain([native("/dev/x"), native("/proc/x")].iter().filter_map(|p| Some(p.parent()?.to_path_buf()))).collect()
}
