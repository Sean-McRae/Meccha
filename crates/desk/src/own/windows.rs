//! A desktop of Windows that is never shown. It needs no driver, no
//! administrator and nothing installed. Windows of one desktop hear only
//! from programs of the same desktop, so a second Meccha works there and is
//! told by a pipe what to do. All that runs there is in one job: when that is
//! closed, also by the end of Meccha, Windows ends all of it.
//!
//! What it is not: no real mouse or keyboard reaches it, the system shell is
//! not there, and the clipboard is the person's (see `win/alone.rs`).

use crate::remote::{Link, Remote, FLAG};
use crate::win::{alone, command_line, installed};
use crate::{view, Desk, Result};
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use windows::core::{link, Interface, BOOL, HRESULT, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM};
use windows::Win32::System::Threading::{PROCESS_INFORMATION, STARTUPINFOW};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

type Raw = *mut c_void;

/// SECURITY_ATTRIBUTES
#[repr(C)]
struct Security {
    size: u32,
    of: Raw,
    inherit: BOOL,
}

link!("kernel32.dll" "system" fn CreateJobObjectW(security: Raw, name: PCWSTR) -> Raw);
link!("kernel32.dll" "system" fn SetInformationJobObject(job: Raw, kind: i32, what: *const c_void, size: u32) -> BOOL);
link!("kernel32.dll" "system" fn QueryInformationJobObject(job: Raw, kind: i32, what: Raw, size: u32, got: *mut u32) -> BOOL);
link!("kernel32.dll" "system" fn AssignProcessToJobObject(job: Raw, process: Raw) -> BOOL);
link!("kernel32.dll" "system" fn TerminateJobObject(job: Raw, code: u32) -> BOOL);
link!("kernel32.dll" "system" fn TerminateProcess(process: Raw, code: u32) -> BOOL);
link!("kernel32.dll" "system" fn ResumeThread(thread: Raw) -> u32);
link!("kernel32.dll" "system" fn CreatePipe(read: *mut Raw, write: *mut Raw, security: *const Security, size: u32) -> BOOL);
link!("kernel32.dll" "system" fn SetHandleInformation(handle: Raw, mask: u32, flags: u32) -> BOOL);
link!("kernel32.dll" "system" fn CreateProcessW(program: PCWSTR, line: PWSTR, process: Raw, thread: Raw, inherit: BOOL, flags: u32, environment: Raw, folder: PCWSTR, start: *const STARTUPINFOW, is: *mut PROCESS_INFORMATION) -> BOOL);
link!("user32.dll" "system" fn CreateDesktopW(name: PCWSTR, device: PCWSTR, mode: Raw, flags: u32, access: u32, security: Raw) -> Raw);
link!("user32.dll" "system" fn CloseDesktop(desktop: Raw) -> BOOL);
link!("shlwapi.dll" "system" fn AssocQueryStringW(flags: u32, what: i32, of: PCWSTR, verb: PCWSTR, out: PWSTR, size: *mut u32) -> HRESULT);

/// A desktop is closed otherwise than all else.
struct Hidden(usize);

impl Drop for Hidden {
    fn drop(&mut self) {
        let _ = unsafe { CloseDesktop(self.0 as Raw) };
    }
}

struct Base {
    job: OwnedHandle,
    _desktop: Hidden,
    name: String,
    dir: PathBuf,
}

pub(super) struct Screen(Arc<Base>);

fn last() -> std::io::Error {
    std::io::Error::last_os_error()
}

fn owned(h: Raw) -> std::io::Result<OwnedHandle> {
    if h.is_null() { Err(last()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(h) }) }
}

/// Start a program. `pipes`: what it reads and where it writes to.
fn launch(line: &str, flags: u32, desktop: Option<&str>, folder: &str, pipes: Option<(&OwnedHandle, &OwnedHandle)>) -> std::io::Result<(OwnedHandle, OwnedHandle)> {
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let folder = HSTRING::from(folder);
    let mut desktop: Vec<u16> = desktop.unwrap_or_default().encode_utf16().chain([0]).collect();
    let mut start = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    if desktop.len() > 1 {
        start.lpDesktop = PWSTR(desktop.as_mut_ptr());
    }
    if let Some((reads, writes)) = pipes {
        // STARTF_USESTDHANDLES
        start.dwFlags.0 |= 0x100;
        start.hStdInput = HANDLE(reads.as_raw_handle());
        start.hStdOutput = HANDLE(writes.as_raw_handle());
    }
    let mut is = PROCESS_INFORMATION::default();
    let begun = unsafe { CreateProcessW(PCWSTR::null(), PWSTR(line.as_mut_ptr()), std::ptr::null_mut(), std::ptr::null_mut(), pipes.is_some().into(), flags, std::ptr::null_mut(), if folder.is_empty() { PCWSTR::null() } else { PCWSTR(folder.as_ptr()) }, &start, &mut is) };
    if !begun.as_bool() {
        return Err(last());
    }
    Ok((owned(is.hProcess.0)?, owned(is.hThread.0)?))
}

fn pipe(child_reads: bool) -> std::io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
    let security = Security { size: std::mem::size_of::<Security>() as u32, of: std::ptr::null_mut(), inherit: true.into() };
    if !unsafe { CreatePipe(&mut read, &mut write, &security, 0) }.as_bool() {
        return Err(last());
    }
    let _ = unsafe { SetHandleInformation(if child_reads { write } else { read }, 1, 0) };
    Ok((owned(read)?, owned(write)?))
}

impl Screen {
    pub(super) fn open() -> Result<Screen> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let bad = |what: &'static str| move |e: std::io::Error| format!("{what}: {e}");
        let name = format!("meccha-screen-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let job = owned(unsafe { CreateJobObjectW(std::ptr::null_mut(), PCWSTR::null()) }).map_err(bad("no job for it"))?;
        // JOBOBJECT_EXTENDED_LIMIT_INFORMATION: 144 bytes, of which only the
        // flags at 16 count. All in the job ends with its last handle.
        let mut limits = [0u64; 18];
        limits[2] = 0x2000;
        if !unsafe { SetInformationJobObject(job.as_raw_handle(), 9, limits.as_ptr().cast(), std::mem::size_of_val(&limits) as u32) }.as_bool() {
            return Err(bad("its programs could not be held together")(last()));
        }
        // GENERIC_ALL
        let desktop = unsafe { CreateDesktopW(PCWSTR(HSTRING::from(&name).as_ptr()), PCWSTR::null(), std::ptr::null_mut(), 0, 0x1000_0000, std::ptr::null_mut()) };
        if desktop.is_null() {
            return Err(bad("Windows opens no second desktop here")(last()));
        }
        let dir = std::env::temp_dir().join(&name);
        let s = Screen(Arc::new(Base { job, _desktop: Hidden(desktop as usize), name, dir }));
        // Whether somebody can work there is known now, not at the first step.
        s.desk()?;
        Ok(s)
    }

    pub(super) fn told(&self) -> String {
        "It is a desktop of Windows that is never shown. There is no real mouse and keyboard: what you do is handed to the window itself, and a program that reads the devices, as many games do, takes nothing. Apps of the Store, the Explorer and what needs an administrator open only on the person's screen and are refused here. A program that runs only once, and runs with the person already, may show itself on their screen. Browsers and programs made like them have a profile of their own here, without the person's sign-ins. The clipboard here is yours and holds text.".into()
    }

    pub(super) fn lives(&self) -> bool {
        true
    }

    pub(super) fn desk(&self) -> Result<Box<dyn Desk>> {
        let base = Arc::downgrade(&self.0);
        Ok(Box::new(Remote::own(Box::new(move || base.upgrade().ok_or("this screen of your own is closed")?.link()))?))
    }
}

impl Base {
    /// Start the one who works there.
    fn link(&self) -> Result<Link> {
        let bad = |e: std::io::Error| format!("Meccha could not be started there: {e}");
        let exe = crate::keeper::meccha("MECCHA_DESK_OWN_HELPER").ok_or("this program has no hands for it")?;
        let ((reads, to), (from, writes)) = (pipe(true).map_err(bad)?, pipe(false).map_err(bad)?);
        let line = command_line(&[exe.to_string_lossy().into_owned(), FLAG.into(), "own".into(), self.dir.to_string_lossy().into_owned()]);
        // Without a console, and still until it is in the job.
        let (process, thread) = launch(&line, 0x0800_0000 | 0x4, Some(&format!("WinSta0\\{}", self.name)), "", Some((&reads, &writes))).map_err(bad)?;
        let is_in = unsafe { AssignProcessToJobObject(self.job.as_raw_handle(), process.as_raw_handle()) }.as_bool();
        let why = last();
        let end = move || {
            let _ = unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        };
        if !is_in {
            end();
            return Err(format!("its programs could not be held together: {why}"));
        }
        unsafe { ResumeThread(thread.as_raw_handle()) };
        drop((reads, writes));
        Link::over(File::from(to), File::from(from), Box::new(end))
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        // Their files are free a moment after they ended.
        for _ in 0..20 {
            if !self.dir.exists() || std::fs::remove_dir_all(&self.dir).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

// ── There ───────────────────────────────────────────────────────────────

/// Work on the desktop this was started on, until nobody asks any more.
pub fn helper() -> ! {
    alone::begin();
    crate::remote::helper()
}

/// Whether this process is one of those on this screen.
pub(crate) fn runs(pid: u32) -> bool {
    // JobObjectBasicProcessIdList of the job this process is in: two
    // numbers, then the processes.
    let mut all = vec![0usize; 4_096];
    let known = unsafe { QueryInformationJobObject(std::ptr::null_mut(), 3, all.as_mut_ptr().cast(), std::mem::size_of_val(&all[..]) as u32, std::ptr::null_mut()) };
    let head = 8 / std::mem::size_of::<usize>();
    let count = unsafe { *(all.as_ptr() as *const u32).add(1) } as usize;
    known.as_bool() && all.iter().skip(head).take(count).any(|p| *p == pid as usize)
}

fn profiles() -> PathBuf {
    std::env::args_os().nth(3).map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("profiles")
}

/// The program a command line begins with, and the rest of it.
fn first(line: &str) -> (String, String) {
    let line = line.trim();
    if let Some((program, rest)) = line.strip_prefix('"').and_then(|l| l.split_once('"')) {
        return (program.into(), rest.trim().into());
    }
    let low = line.to_ascii_lowercase();
    let end = low.find(".exe").map(|at| at + 4).filter(|at| line.is_char_boundary(*at)).or_else(|| line.find(' ')).unwrap_or(line.len());
    (line[..end].into(), line[end..].trim().into())
}

/// The command that opens such a file or address, with this one in it.
fn opener(of: &str, what: &str) -> Option<(String, String)> {
    let mut out = vec![0u16; 4_096];
    let mut size = out.len() as u32;
    // ASSOCF_IS_PROTOCOL for an address; ASSOCSTR_COMMAND
    let done = unsafe { AssocQueryStringW(if of.starts_with('.') { 0 } else { 0x1000 }, 1, PCWSTR(HSTRING::from(of).as_ptr()), PCWSTR::null(), PWSTR(out.as_mut_ptr()), &mut size) };
    let line = String::from_utf16_lossy(&out[..out.iter().position(|c| *c == 0).unwrap_or(0)]);
    if done.is_err() || line.trim().is_empty() {
        return None;
    }
    let (program, rest) = first(&line);
    Some((program, filled(&rest, what)))
}

fn filled(rest: &str, what: &str) -> String {
    let mut is_in = false;
    let mut out = rest.replace("%*", "");
    for mark in ["%1", "%L", "%l", "%V", "%v", "%U", "%u"] {
        for (had, put) in [(format!("\"{mark}\""), format!("\"{what}\"")), (mark.to_string(), if rest.contains("--single-argument") { what.to_string() } else { format!("\"{what}\"") })] {
            if out.contains(&had) {
                is_in = true;
                out = out.replace(&had, &put);
            }
        }
    }
    if is_in { out.trim().into() } else { format!("{} \"{what}\"", out.trim()).trim().into() }
}

/// A shortcut of the start menu: its program and what that is given.
fn leads_to(shortcut: &Path) -> Option<(String, String)> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        link.cast::<IPersistFile>().ok()?.Load(PCWSTR(HSTRING::from(shortcut.as_os_str()).as_ptr()), STGM(0)).ok()?;
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]);
        let (mut path, mut args) = (vec![0u16; 1_024], vec![0u16; 4_096]);
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
        let _ = link.GetArguments(&mut args);
        Some((text(&path), text(&args))).filter(|l| !l.0.is_empty())
    }
}

/// The shortcuts of the start menu, by what they are called.
fn shortcuts() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut left: Vec<PathBuf> = ["APPDATA", "ProgramData"].iter().filter_map(std::env::var_os).map(|d| Path::new(&d).join("Microsoft\\Windows\\Start Menu\\Programs")).collect();
    while let Some(dir) = left.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                left.push(path);
            } else if path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                out.push((path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), path));
            }
        }
    }
    out
}

/// How well a name fits what was asked for; the smaller the better.
fn fits(called: &str, asked: &str) -> Option<(u8, usize)> {
    let (c, low) = (called.to_lowercase(), asked.to_lowercase());
    let low = low.trim_end_matches(".exe");
    let rank = if c == low { 0 } else if c.starts_with(low) { 1 } else if low.split(' ').all(|x| c.contains(x)) { 2 } else { return None };
    Some((rank, c.len()))
}

/// Where the system finds a program by its bare name.
fn found(name: &str) -> Option<PathBuf> {
    if name.contains(['/', '\\']) {
        return None;
    }
    let names: Vec<String> = if Path::new(name).extension().is_some() { vec![name.into()] } else { ["exe", "com", "bat", "cmd"].iter().map(|x| format!("{name}.{x}")).collect() };
    if let Some(p) = names.iter().find_map(|n| crate::which(n)) {
        return Some(p);
    }
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let key = HSTRING::from(format!("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{}", names[0]));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| {
        let mut out = vec![0u16; 1_024];
        let mut size = out.len() as u32 * 2;
        let done = unsafe { RegGetValueW(root, &key, PCWSTR::null(), RRF_RT_REG_SZ, None, Some(out.as_mut_ptr().cast()), Some(&mut size)) };
        let path = String::from_utf16_lossy(&out[..out.iter().position(|c| *c == 0).unwrap_or(0)]);
        (done.is_ok() && !path.is_empty()).then(|| PathBuf::from(path.trim_matches('"')))
    })
}

/// Whether a program works in a console: so its file says.
fn is_console(program: &Path) -> bool {
    let mut head = vec![0u8; 4_096];
    let n = File::open(program).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
    let at = |i: usize| (i + 1 < n).then(|| u16::from_le_bytes([head[i], head[i + 1]]) as usize);
    at(0x3c).and_then(|pe| at(pe + 0x5c)) == Some(3)
}

/// The same as on other systems: see `nix::chromes`.
fn lies_by(program: &Path, file: &str) -> bool {
    let Some(dir) = program.parent() else { return false };
    dir.join(file).is_file() || std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.path().join(file).is_file())
}

/// Start a program here, or what opens a file or an address. Windows would
/// hand some of them to the shell, and that is on the person's screen: so
/// each is started from here, or it is said why not.
pub(crate) fn start(name: &str, args: &[String]) -> Result<()> {
    let theirs = |what: &str| Err(format!("{what} opens only on the person's screen, not on one of your own: nothing was started"));
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let name = match name.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("{home}{rest}"),
        _ => name.to_string(),
    };
    let args = command_line(args);
    let path = Path::new(&name);
    let scheme = name.split_once(':').map(|s| s.0).filter(|s| s.len() > 1 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b)));
    let (program, given) = if let Some(scheme) = scheme {
        let Some(found) = opener(scheme, &name) else { return theirs(&format!("\"{scheme}:\" belongs to the system or an app of the Store, and it")) };
        found
    } else if path.is_absolute() && path.is_dir() {
        return theirs("A folder");
    } else if path.is_absolute() && path.is_file() {
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        match kind.as_str() {
            "exe" | "com" | "bat" | "cmd" => (name.clone(), args),
            "lnk" => leads_to(path).map(|(p, had)| (p, format!("{had} {args}").trim().to_string())).ok_or("this shortcut leads to no program")?,
            _ => opener(&format!(".{kind}"), &name).ok_or_else(|| format!("no program here opens .{kind} files on a screen of your own: open a program, and give it this file in args"))?,
        }
    } else if let Some(p) = found(&name) {
        (p.to_string_lossy().into_owned(), args)
    } else {
        let asked = view::squash(&name);
        let mut all: Vec<_> = shortcuts().into_iter().filter_map(|(called, path)| Some((fits(&called, &asked)?, path))).collect();
        all.sort();
        match all.iter().find_map(|(_, path)| leads_to(path)) {
            Some((p, had)) => (p, format!("{had} {args}").trim().to_string()),
            None if installed().unwrap_or_default().iter().any(|(called, _)| fits(called, &asked).is_some()) => return theirs(&format!("\"{name}\" is an app of the Store or a part of the system, and it")),
            None => return Err(format!("\"{name}\" is no program, file or address here")),
        }
    };
    let is = PathBuf::from(&program);
    let low = program.to_lowercase();
    if low.contains("\\windowsapps\\") {
        return theirs("An app of the Store");
    }
    let file = is.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    if file == "explorer.exe" {
        return theirs("The Explorer");
    }
    let mut given = given;
    let own = profiles().join(is.file_stem().unwrap_or_default());
    // With the person's profile it would only tell the one that runs on their
    // screen to open another window.
    if lies_by(&is, "chrome_100_percent.pak") && !given.contains("--user-data-dir") {
        given = format!("\"--user-data-dir={}\" --no-first-run --no-default-browser-check {given}", own.display());
    } else if lies_by(&is, "omni.ja") && !given.to_lowercase().contains("-profile") && std::fs::create_dir_all(&own).is_ok() {
        given = format!("-no-remote -profile \"{}\" {given}", own.display());
    }
    let system = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let line = if file.ends_with(".bat") || file.ends_with(".cmd") {
        format!("\"{system}\\System32\\conhost.exe\" \"{system}\\System32\\cmd.exe\" /c \"\"{program}\" {given}\"")
    } else if is_console(&is) {
        // By itself the system may show it in a terminal of the person's.
        format!("\"{system}\\System32\\conhost.exe\" \"{program}\" {given}")
    } else {
        format!("\"{program}\" {given}")
    };
    launch(line.trim_end(), 0, None, &home, None).map(|_| ()).map_err(|e| match e.raw_os_error() {
        Some(740) => format!("\"{name}\" wants the rights of an administrator, and that question comes only on the person's screen: nothing was started"),
        _ => format!("\"{name}\" did not start: {e}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_of_the_system_is_taken_apart_and_filled() {
        assert_eq!(first("\"C:\\a b\\x.exe\" --one %1"), ("C:\\a b\\x.exe".into(), "--one %1".into()));
        assert_eq!(first("C:\\a b\\x.EXE %1"), ("C:\\a b\\x.EXE".into(), "%1".into()));
        assert_eq!(first("notepad"), ("notepad".into(), String::new()));
        assert_eq!(filled("--one \"%1\" %*", "C:\\my file.txt"), "--one \"C:\\my file.txt\"");
        assert_eq!(filled("%1", "C:\\my file.txt"), "\"C:\\my file.txt\"");
        assert_eq!(filled("--single-argument %1", "https://a.example"), "--single-argument https://a.example");
        assert_eq!(filled("", "a"), "\"a\"");
    }

    #[test]
    fn a_console_program_is_known_by_its_file() {
        let system = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        assert!(is_console(&system.join("cmd.exe")) && !is_console(&system.join("charmap.exe")));
    }

    #[test]
    fn what_has_no_place_here_is_refused_in_words() {
        let home = std::env::var("USERPROFILE").unwrap();
        for what in [home.as_str(), "explorer.exe"] {
            let e = start(what, &[]).unwrap_err();
            assert!(e.contains("only on the person's screen") && e.contains("nothing was started"), "{e}");
        }
        assert!(start("no such thing at all", &[]).unwrap_err().contains("no program, file or address"));
    }
}
