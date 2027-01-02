//! Incognito: a session of which nothing stays on this computer.
//!
//! Everything Meccha keeps, it keeps below its settings folder and in the
//! system's folder for temporary files. So an incognito session gets both
//! anew: the person's settings, skills and rules are copied in, their chats,
//! memory and logins are not, and when the session is over both folders go.
//! No part of Meccha has to know of it to be covered. The few that write into
//! the project itself ask [`on`].
//!
//! The folders belong to a process of their own (`meccha __incognito`). It
//! makes them, says where they are, and waits for the end of its input, which
//! comes however the one who started it ends, also by a crash. Where that
//! process is ended too (the computer goes off), the next start of any Meccha
//! clears away what is left: whoever owns such a folder holds its lock.

use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

pub const FLAG: &str = "--incognito";
/// The argument with which Meccha owns the folders of such a session.
pub const HOLD: &str = "__incognito";
const ENV: &str = "MECCHA_INCOGNITO";
/// The person's real settings folder.
const FROM: &str = "MECCHA_INCOGNITO_FROM";
const LOCK: &str = "lock";

/// What of the person's settings folder goes along: how Meccha is set up and
/// what it can do. Not what was said, noted, asked or visited.
const ALONG: &[&str] = &[
    "config.json", "settings.json", "mcp.json", "agreed.json", "trust.json", "talk.key", "machine.json", "swarm.json", "instruments.json", "MECCHA.md",
    "rules", "skills", "agents", "commands", "plugins", "profiles", "extensions", "models", "security", "machine",
];

/// Whether this process belongs to an incognito session.
pub fn on() -> bool {
    std::env::var_os(ENV).is_some_and(|id| !id.is_empty())
}

/// The person's real settings folder, while this session has one of its own.
pub fn from() -> Option<PathBuf> {
    on().then(|| std::env::var_os(FROM).map(PathBuf::from)).flatten()
}

/// Called first thing, while there is one thread and no settings were read.
pub fn begin() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == HOLD) {
        hold();
    }
    if on() {
        return; // the app, or a session around this one, has made the folders
    }
    if let Some(root) = root().filter(|r| r.is_dir()) {
        sweep(&root);
    }
    if !args.iter().take_while(|a| *a != "--").any(|a| a == FLAG) {
        return;
    }
    if let Err(why) = open() {
        // Never on as an ordinary session: that one would be kept.
        eprintln!("An incognito session could not be started, so nothing was: {why}");
        std::process::exit(1);
    }
}

/// Start the owner of the folders, and work in them from here on.
fn open() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut owner = std::process::Command::new(exe);
    owner.arg(HOLD).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // On its own: Ctrl+C here and closing the terminal do not reach it.
    let mut owner = meccha_sys::proc::spawn_session(&mut owner).map_err(|e| e.to_string())?;
    let mut line = String::new();
    let said = owner.stdout.take().ok_or("no answer")?;
    std::io::BufReader::new(said).read_line(&mut line).map_err(|e| e.to_string())?;
    let said: Value = serde_json::from_str(&line).map_err(|_| "its own folder could not be made".to_string())?;
    let env = said["env"].as_object().ok_or_else(|| said["error"].as_str().unwrap_or("its own folder could not be made").to_string())?;
    for (name, value) in env {
        std::env::set_var(name, value.as_str().unwrap_or_default());
    }
    // Its input ends with this process, in whatever way that ends.
    std::mem::forget(owner.stdin.take());
    Ok(())
}

/// Where such folders are: with what may go at any time.
fn root() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("meccha").join("incognito"))
}

/// The temporary files of one. A short path: sockets lie in it, and theirs
/// may be no longer than about a hundred bytes.
fn temp_of(id: &str) -> PathBuf {
    let base = if cfg!(unix) && Path::new("/tmp").is_dir() { PathBuf::from("/tmp") } else { std::env::temp_dir() };
    base.join(format!("meccha-incognito-{id}"))
}

/// Own the folders of one session until the input ends, then remove them.
fn hold() -> ! {
    let say = |line: Value| {
        let mut out = std::io::stdout();
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    };
    let (id, dir, lock) = match make() {
        Ok(made) => made,
        Err(why) => {
            say(json!({"error": why.to_string()}));
            std::process::exit(1);
        }
    };
    let temp = temp_of(&id);
    let mut env = json!({
        ENV: id,
        FROM: crate::config::config_dir(),
        "MECCHA_CONFIG_DIR": dir.join("config"),
        "MECCHA_MACHINE_DIR": dir.join("machine"),
    });
    for name in if cfg!(windows) { &["TEMP", "TMP"][..] } else { &["TMPDIR"][..] } {
        env[*name] = json!(temp);
    }
    say(json!({"env": env}));
    let _ = std::io::copy(&mut std::io::stdin().lock().take(u64::MAX), &mut std::io::sink());
    drop(lock);
    // What the session started may take a moment to end, and hold files open.
    let until = Instant::now() + Duration::from_secs(60);
    while !(remove(&dir) & remove(&temp)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
    }
    // A program that ends now may still write its last file.
    std::thread::sleep(Duration::from_secs(2));
    remove(&dir);
    remove(&temp);
    std::process::exit(0);
}

fn make() -> std::io::Result<(String, PathBuf, File)> {
    let root = root().ok_or_else(|| std::io::Error::other("this system names no folder for passing files"))?;
    std::fs::create_dir_all(&root)?;
    let id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let (dir, temp, config) = (root.join(&id), temp_of(&id), root.join(&id).join("config"));
    meccha_sys::fs::mkdir_private(&dir)?;
    let lock = File::create(dir.join(LOCK))?;
    meccha_sys::fs::try_lock(&lock)?;
    meccha_sys::fs::mkdir_private(&temp)?;
    std::fs::create_dir(&config)?;
    take_along(&crate::config::config_dir(), &config);
    let machine = dir.join("machine");
    std::fs::create_dir(&machine)?;
    // What was tried on this machine: programs and drawing, no content.
    for name in ["machine.json", "graphics.txt"] {
        if let Some(known) = std::env::var_os("MECCHA_MACHINE_DIR").map(PathBuf::from).or_else(|| Some(dirs::cache_dir()?.join("meccha"))) {
            let _ = std::fs::copy(known.join(name), machine.join(name));
        }
    }
    Ok((id, dir, lock))
}

/// Copy [`ALONG`] from the real settings folder into `to`.
fn take_along(real: &Path, to: &Path) {
    for name in ALONG {
        for entry in walkdir::WalkDir::new(real.join(name)).follow_links(true).into_iter().flatten() {
            let Ok(rel) = entry.path().strip_prefix(real) else { continue };
            let there = to.join(rel);
            let _ = if entry.file_type().is_dir() { std::fs::create_dir_all(&there) } else { std::fs::copy(entry.path(), &there).map(|_| ()) };
        }
    }
    // Entries the person has not agreed to stay left out. A folder without a
    // book of that would count as a first start, where all there is holds.
    if !to.join(crate::security::agreed::FILE).exists() && !crate::security::agreed::never_begun(real) {
        let _ = std::fs::write(to.join(crate::security::agreed::FILE), "{}\n");
    }
}

/// Clear away what sessions left whose owner is gone.
fn sweep(root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Only what was made here: the name, and the lock in it.
        if name.len() != 8 || !name.bytes().all(|b| b.is_ascii_hexdigit()) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = entry.path();
        // A new one may not have its lock yet.
        let young = entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().map_or(true, |age| age < Duration::from_secs(60)));
        let owned = File::open(path.join(LOCK)).is_ok_and(|lock| meccha_sys::fs::try_lock(&lock).is_err());
        if !young && !owned {
            remove(&temp_of(&name));
            remove(&path);
        }
    }
}

/// Remove `path` with all in it, as far as it goes: one file that is still
/// open does not keep the others. Links are removed, never followed. Says
/// whether it is gone.
fn remove(path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else { return true };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            remove(&entry.path());
        }
        let _ = std::fs::remove_dir(path);
    } else if std::fs::remove_file(path).is_err() && std::fs::remove_dir(path).is_err() && cfg!(windows) && !meta.file_type().is_symlink() {
        // Windows keeps a file that is marked read-only, as git marks its own.
        let mut may = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        may.set_readonly(false);
        let _ = std::fs::set_permissions(path, may).and_then(|()| std::fs::remove_file(path));
    }
    path.symlink_metadata().is_err()
}

/// For the model: what it must not promise, and where nothing may be left.
pub const NOTE: &str = "This is an incognito session. Everything kept by Meccha goes when it closes: the conversation, memory, lessons, rules and skills noted in it, screenshots, and the browser's logins. So nothing can be remembered for later; when the person asks for that, say so. Only files in the person's own folders stay. Put there what they asked for, and no notes, logs or copies of your own.";

/// For the person, where the session begins.
pub const LINE: &str = "Incognito: nothing of this session is kept once it closes. Files it makes in your folders stay, and the model's provider sees your messages as always.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setup_goes_along_and_what_was_said_does_not() {
        let (real, to) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for file in ["config.json", "rules/a.md", "skills/kiln/SKILL.md", "history.txt", "memory/notes/a.md", "projects/x/s.jsonl", "browser/Cookies", "audit/a.jsonl", "prompts/p.json"] {
            let path = real.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        take_along(real.path(), to.path());
        for file in ["config.json", "rules/a.md", "skills/kiln/SKILL.md"] {
            assert!(to.path().join(file).is_file(), "{file}");
        }
        for name in ["history.txt", "memory", "projects", "browser", "audit", "prompts"] {
            assert!(!to.path().join(name).exists(), "{name}");
        }
    }

    #[test]
    fn what_is_left_over_goes_and_what_is_in_use_stays() {
        let root = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let make = |name: &str| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(dir.join("config/projects")).unwrap();
            let file = dir.join("config/projects/s.jsonl");
            std::fs::write(&file, "said").unwrap();
            let mut may = std::fs::metadata(&file).unwrap().permissions();
            may.set_readonly(true);
            std::fs::set_permissions(&file, may).unwrap();
            File::create(dir.join(LOCK)).unwrap()
        };
        let (gone, used, young, other) = (make("0123abcd"), make("89abcdef"), make("00000000"), make("a person's own"));
        meccha_sys::fs::try_lock(&used).unwrap();
        drop((gone, young, other));
        for name in ["0123abcd", "89abcdef", "a person's own"] {
            age(&root.path().join(name), old);
        }
        sweep(root.path());
        assert!(!root.path().join("0123abcd").exists());
        for name in ["89abcdef", "00000000", "a person's own"] {
            assert!(root.path().join(name).join("config/projects/s.jsonl").is_file(), "{name}");
        }
    }

    fn age(dir: &Path, to: std::time::SystemTime) {
        #[cfg(windows)]
        let dir = {
            use std::os::windows::fs::OpenOptionsExt as _;
            // A folder is opened for writing its times with this flag.
            std::fs::OpenOptions::new().write(true).custom_flags(0x0200_0000).open(dir).unwrap()
        };
        #[cfg(unix)]
        let dir = File::open(dir).unwrap();
        dir.set_modified(to).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_goes_and_what_it_leads_to_stays() {
        let (own, theirs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(theirs.path().join("letter.txt"), "mine").unwrap();
        let dir = own.path().join("d");
        std::fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink(theirs.path(), dir.join("link")).unwrap();
        assert!(remove(&dir));
        assert!(theirs.path().join("letter.txt").is_file());
    }
}
