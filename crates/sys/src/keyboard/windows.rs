//! Windows: the program gets a console of its own, whose window is never
//! shown. A process is in one console at a time, so Meccha looks into that
//! one, and types there, through a second Meccha that joins it for the moment
//! it takes.

use super::{Echo, Look};
use std::io::{self, Read as _, Write as _};
use std::os::windows::io::AsRawHandle as _;
use std::os::windows::process::CommandExt as _;
use std::process::Stdio;
use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleMode, GetConsoleScreenBufferInfo, ReadConsoleOutputCharacterW, WriteConsoleInputW, CONSOLE_SCREEN_BUFFER_INFO, COORD, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    INPUT_RECORD, INPUT_RECORD_0, KEY_EVENT, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0,
};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, WaitForSingleObject, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW, INFINITE, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
};

/// The argument with which Meccha runs as one of the helpers here.
const ARG: &str = "__console";

pub struct Keyboard {
    pid: u32,
}

/// Start `argv` in a group of its own with a keyboard, its output piped.
/// `set` adds what else it needs. The console is there once a program is in
/// it, so the first in it is a Meccha that hands its keyboard on.
pub fn spawn(argv: &[String], set: impl FnOnce(&mut Command)) -> io::Result<(Child, Keyboard)> {
    use crate::proc::SpawnGroup as _;
    let mut command = Command::new(std::env::current_exe()?);
    command.args([ARG, "run"]);
    // PowerShell would refuse to ask.
    command.args(argv.iter().enumerate().filter(|(at, arg)| *at > 3 || *arg != "-NonInteractive").map(|(_, arg)| arg));
    set(&mut command);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = command.spawn_group()?;
    let pid = child.id().unwrap_or_default();
    Ok((child, Keyboard { pid }))
}

impl Keyboard {
    pub fn look(&self) -> Look {
        look(self.pid)
    }

    /// Type `keys`, as a terminal sends them.
    pub fn press(&self, keys: &str) -> io::Result<()> {
        let mut helper = helper("press", self.pid).stdin(Stdio::piped()).stdout(Stdio::null()).spawn()?;
        // Over the pipe: an argument can be read by every program.
        helper.stdin.take().map_or(Ok(()), |mut to| to.write_all(keys.as_bytes()))?;
        match helper.wait()?.success() {
            true => Ok(()),
            false => Err(io::Error::other("the program's console is gone")),
        }
    }
}

fn helper(what: &str, pid: u32) -> std::process::Command {
    let mut helper = std::process::Command::new(std::env::current_exe().unwrap_or_else(|_| "meccha".into()));
    helper.args([ARG, what, &pid.to_string()]).creation_flags(CREATE_NO_WINDOW).stderr(Stdio::null());
    helper
}

/// How things stand in the console that process `pid` is in.
pub fn look(pid: u32) -> Look {
    let said = helper("look", pid).stdin(Stdio::null()).output().map(|done| String::from_utf8_lossy(&done.stdout).into_owned()).unwrap_or_default();
    let mut parts = said.splitn(3, '\n');
    let mode = parts.next().and_then(|mode| mode.parse::<u32>().ok());
    let place = parts.next().unwrap_or_default().to_string();
    let row = parts.next().unwrap_or_default().to_string();
    let echo = match mode.map(|mode| (mode & ENABLE_ECHO_INPUT != 0, mode & ENABLE_LINE_INPUT != 0)) {
        Some((true, true)) => Echo::On,
        Some((false, true)) => Echo::Off,
        _ => Echo::Unsure,
    };
    let at = {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (&place, &row).hash(&mut hasher);
        hasher.finish()
    };
    Look { echo, row, at }
}

/// The helpers: called first in `main`, returns only when the arguments are
/// not a call for one.
pub fn run_helper() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != ARG) {
        return;
    }
    let what = args.next().unwrap_or_default();
    if what == "run" {
        std::process::exit(open_console().unwrap_or(1));
    }
    if what == "in" {
        std::process::exit(run(&args.collect::<Vec<_>>()));
    }
    let pid = args.next().and_then(|pid| pid.to_str()?.parse::<u32>().ok()).unwrap_or(0);
    let mut keys = String::new();
    if what == "press" && io::stdin().read_to_string(&mut keys).is_err() {
        std::process::exit(1);
    }
    // SAFETY: console calls without pointers.
    let joined = pid != 0
        && unsafe {
            FreeConsole();
            AttachConsole(pid) != 0
        };
    let done = joined && if what == "press" { press(&keys).is_some() } else { tell() };
    std::process::exit(i32::from(!done));
}

fn console(name: &str) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).write(true).open(name)
}

/// Start this program once more, in a new console, and end as it does. That
/// console has a window, though never a visible one: the programs of Git Bash
/// refuse one without. This process joins it, so that its own number stands
/// for the console.
fn open_console() -> Option<i32> {
    // SAFETY: the text of the command line stays as long as the process.
    let line = unsafe {
        let line = GetCommandLineW();
        let len = (0..).take_while(|at| *line.add(*at) != 0).count();
        std::slice::from_raw_parts(line, len)
    };
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let (from, to) = (units(&format!(" {ARG} run ")), units(&format!(" {ARG} in ")));
    let at = line.windows(from.len()).position(|part| part == from)?;
    let mut line = [&line[..at], &to, &line[at + from.len()..], &[0]].concat();
    // SAFETY: plain numbers, and null for what is not given.
    let (mut start, mut started): (STARTUPINFOW, PROCESS_INFORMATION) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    start.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    // The window's state stays 0, which is hidden.
    start.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
    start.hStdOutput = io::stdout().as_raw_handle() as HANDLE;
    start.hStdError = io::stderr().as_raw_handle() as HANDLE;
    use std::ptr::null;
    // SAFETY: a command line that ends in 0 and may be written to, and two
    // structures of our own.
    if unsafe { CreateProcessW(null(), line.as_mut_ptr(), null(), null(), 1, CREATE_NEW_CONSOLE, null(), null(), &start, &mut started) } == 0 {
        eprintln!("Could not open a console: {}", io::Error::last_os_error());
        return None;
    }
    let mut code = 1;
    // SAFETY: the process that was just started; its handle is ours.
    unsafe {
        FreeConsole();
        // Its console is there a moment after it began.
        while AttachConsole(started.dwProcessId) == 0 && WaitForSingleObject(started.hProcess, 5) != 0 {}
        WaitForSingleObject(started.hProcess, INFINITE);
        GetExitCodeProcess(started.hProcess, &mut code);
    }
    Some(code as i32)
}

/// The first program in the console: it starts the command there, with the
/// console as its input, and ends as the command does.
fn run(argv: &[std::ffi::OsString]) -> i32 {
    let Some((program, args)) = argv.split_first() else { return 1 };
    let input = console("CONIN$").map_or_else(|_| Stdio::null(), Stdio::from);
    match std::process::Command::new(program).args(args).stdin(input).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("Could not start {}: {err}", program.to_string_lossy());
            127
        }
    }
}

/// Print the console's mode, where its cursor is, and the line it is in.
fn tell() -> bool {
    let (Ok(input), Ok(output)) = (console("CONIN$"), console("CONOUT$")) else { return false };
    let mut mode = 0;
    // SAFETY: an open console, and a place for the answer.
    if unsafe { GetConsoleMode(input.as_raw_handle() as HANDLE, &mut mode) } == 0 {
        return false;
    }
    let screen = output.as_raw_handle() as HANDLE;
    // SAFETY: plain numbers, filled by the call.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    let mut row = String::new();
    // SAFETY: an open console, and a place for the answer.
    if unsafe { GetConsoleScreenBufferInfo(screen, &mut info) } != 0 {
        let mut text = vec![0u16; info.dwSize.X.max(0) as usize];
        let mut got = 0;
        // SAFETY: a buffer of the length that is named.
        unsafe { ReadConsoleOutputCharacterW(screen, text.as_mut_ptr(), text.len() as u32, COORD { X: 0, Y: info.dwCursorPosition.Y }, &mut got) };
        text.truncate(got as usize);
        row = String::from_utf16_lossy(&text).trim_end().to_string();
    }
    let said = format!("{mode}\n{},{}\n{row}", info.dwCursorPosition.X, info.dwCursorPosition.Y);
    io::stdout().write_all(said.as_bytes()).and_then(|_| io::stdout().flush()).is_ok()
}

/// The keys a terminal sends as more than a character, by their number.
const NAMED: &[(&str, u16)] = &[
    ("\x1b[A", 0x26),
    ("\x1b[B", 0x28),
    ("\x1b[C", 0x27),
    ("\x1b[D", 0x25),
    ("\x1b[H", 0x24),
    ("\x1b[F", 0x23),
    ("\x1b[5~", 0x21),
    ("\x1b[6~", 0x22),
    ("\x1b[3~", 0x2e),
];

fn press(mut keys: &str) -> Option<()> {
    let input = console("CONIN$").ok()?;
    let mut events = Vec::new();
    let mut push = |key: u16, unit: u16| {
        for down in [1, 0] {
            let event = KEY_EVENT_RECORD { bKeyDown: down, wRepeatCount: 1, wVirtualKeyCode: key, wVirtualScanCode: 0, uChar: KEY_EVENT_RECORD_0 { UnicodeChar: unit }, dwControlKeyState: 0 };
            events.push(INPUT_RECORD { EventType: KEY_EVENT as u16, Event: INPUT_RECORD_0 { KeyEvent: event } });
        }
    };
    while let Some(first) = keys.chars().next() {
        if let Some((sent, key)) = NAMED.iter().find(|(sent, _)| keys.starts_with(sent)) {
            push(*key, 0);
            keys = &keys[sent.len()..];
            continue;
        }
        let key = match first {
            '\r' => 0x0d,
            '\t' => 0x09,
            '\x7f' => 0x08,
            '\x1b' => 0x1b,
            _ => 0,
        };
        let first = if first == '\x7f' { '\x08' } else { first };
        let mut units = [0; 2];
        first.encode_utf16(&mut units).iter().for_each(|unit| push(key, *unit));
        keys = &keys[keys.chars().next()?.len_utf8()..];
    }
    // A console takes only so many at once.
    for part in events.chunks(512) {
        let mut taken = 0;
        // SAFETY: an open console and events of the length that is named.
        if unsafe { WriteConsoleInputW(input.as_raw_handle() as HANDLE, part.as_ptr(), part.len() as u32, &mut taken) } == 0 {
            return None;
        }
    }
    Some(())
}
