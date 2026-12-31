use super::{Ready, Stream};
use std::collections::VecDeque;
use std::io::{self, IsTerminal as _};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{SetHandleInformation, ERROR_BROKEN_PIPE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
use windows_sys::Win32::System::Console::{
    FlushConsoleInputBuffer, GetConsoleMode, GetConsoleScreenBufferInfo, GetNumberOfConsoleInputEvents, GetStdHandle, ReadConsoleInputW, SetConsoleMode, SetStdHandle, CONSOLE_SCREEN_BUFFER_INFO,
    ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, INPUT_RECORD, KEY_EVENT,
    STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};

fn std_handle(stream: Stream) -> HANDLE {
    // SAFETY: takes a number; the handle is not ours to close.
    unsafe {
        GetStdHandle(match stream {
            Stream::In => STD_INPUT_HANDLE,
            Stream::Out => STD_OUTPUT_HANDLE,
            Stream::Err => STD_ERROR_HANDLE,
        })
    }
}

fn console_mode(handle: HANDLE) -> Option<u32> {
    let mut mode = 0;
    // SAFETY: a place for the answer; a handle that is no console fails.
    (unsafe { GetConsoleMode(handle, &mut mode) } != 0).then_some(mode)
}

/// The keyboard's settings.
#[derive(Clone, Copy)]
pub struct Mode {
    console: u32,
    /// Enter arrives as `\n`, not `\r`.
    enter_is_newline: bool,
}

static ENTER_IS_NEWLINE: AtomicBool = AtomicBool::new(false);

/// The keyboard's settings now. `None` without a terminal.
pub fn mode() -> Option<Mode> {
    Some(Mode { console: console_mode(std_handle(Stream::In))?, enter_is_newline: ENTER_IS_NEWLINE.load(Ordering::SeqCst) })
}

impl Mode {
    /// Apply these settings. False when the terminal refused them.
    pub fn set(&self) -> bool {
        ENTER_IS_NEWLINE.store(self.enter_is_newline, Ordering::SeqCst);
        // SAFETY: a handle and a number.
        unsafe { SetConsoleMode(std_handle(Stream::In), self.console) != 0 }
    }

    fn keys(mut self, off: u32, enter_is_newline: bool) -> Self {
        self.console = self.console & !off | ENABLE_VIRTUAL_TERMINAL_INPUT;
        self.enter_is_newline = enter_is_newline;
        self
    }

    /// Every key as it comes, Ctrl+C (0x03) and Esc (0x1b) included.
    pub fn raw(self) -> Self {
        self.keys(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT, false)
    }

    /// Keys come one by one and unseen, Enter as a line's end; Ctrl+C still
    /// interrupts.
    pub fn listening(self) -> Self {
        self.keys(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT, true)
    }

    /// Keys are unseen and kept as typed, for whoever reads them next.
    pub fn quiet(self) -> Self {
        self.keys(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT, false)
    }

    /// As a program that reads lines expects it.
    pub fn echoing(mut self) -> Self {
        self.console = self.console & !ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT;
        self.enter_is_newline = false;
        self
    }

    /// As a shell leaves it.
    pub fn cooked(self) -> Self {
        self.echoing()
    }

    pub fn echoes(&self) -> bool {
        self.console & ENABLE_ECHO_INPUT != 0
    }
}

/// Keys taken from the console and not read yet, as the bytes a terminal
/// sends.
struct Typed {
    bytes: VecDeque<u8>,
    /// The first half of a character that comes in two.
    half: Option<u16>,
}

static TYPED: Mutex<Typed> = Mutex::new(Typed { bytes: VecDeque::new(), half: None });

fn typed() -> std::sync::MutexGuard<'static, Typed> {
    TYPED.lock().unwrap_or_else(|p| p.into_inner())
}

impl Typed {
    fn push(&mut self, unit: u16) {
        let units = match self.half.take() {
            Some(first) => vec![first, unit],
            None if (0xd800..0xdc00).contains(&unit) => {
                self.half = Some(unit);
                return;
            }
            None => vec![unit],
        };
        for c in char::decode_utf16(units) {
            let c = match c.unwrap_or(char::REPLACEMENT_CHARACTER) {
                '\r' if ENTER_IS_NEWLINE.load(Ordering::SeqCst) => '\n',
                c => c,
            };
            self.bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
        }
    }

    /// Take what the console holds, without waiting. False when it is gone.
    fn pump(&mut self, console: HANDLE) -> bool {
        loop {
            let mut count = 0;
            // SAFETY: a place for the count.
            if unsafe { GetNumberOfConsoleInputEvents(console, &mut count) } == 0 {
                return false;
            }
            if count == 0 {
                return true;
            }
            // SAFETY: plain data; as many records as there is room for.
            let mut records: [INPUT_RECORD; 64] = unsafe { std::mem::zeroed() };
            let mut got = 0;
            if unsafe { ReadConsoleInputW(console, records.as_mut_ptr(), records.len() as u32, &mut got) } == 0 {
                return false;
            }
            for record in &records[..got as usize] {
                if u32::from(record.EventType) != KEY_EVENT {
                    continue;
                }
                // SAFETY: the event type says which member is set.
                let (key, unit) = unsafe { (record.Event.KeyEvent, record.Event.KeyEvent.uChar.UnicodeChar) };
                // A character typed by its number arrives as Alt is let go.
                const ALT: u16 = 0x12;
                if unit != 0 && (key.bKeyDown != 0 || key.wVirtualKeyCode == ALT) {
                    for _ in 0..key.wRepeatCount.max(1) {
                        self.push(unit);
                    }
                }
            }
        }
    }
}

/// Forget keys typed and not read.
pub fn flush_input() {
    let mut typed = typed();
    typed.bytes.clear();
    typed.half = None;
    // SAFETY: a handle; anything but a console refuses.
    unsafe { FlushConsoleInputBuffer(std_handle(Stream::In)) };
}

/// Wait up to `timeout_ms` (negative: for ever) for input.
pub fn wait(timeout_ms: i32) -> Ready {
    let input = std_handle(Stream::In);
    let until = u64::try_from(timeout_ms).ok().map(|ms| Instant::now() + Duration::from_millis(ms));
    if console_mode(input).is_none() {
        return wait_for_pipe(input, until);
    }
    loop {
        {
            let mut typed = typed();
            let open = typed.pump(input);
            if !typed.bytes.is_empty() {
                return Ready::Yes;
            }
            if !open {
                return Ready::Closed;
            }
        }
        let left = match until {
            None => INFINITE,
            // Rounded up, so as not to spin through the last millisecond.
            Some(until) => match until.saturating_duration_since(Instant::now()) {
                Duration::ZERO => return Ready::No,
                left => left.as_micros().div_ceil(1000) as u32,
            },
        };
        // SAFETY: a console handle, signalled while it holds events. Some
        // (a key let go, a new size) are no input: the loop goes on.
        match unsafe { WaitForSingleObject(input, left) } {
            WAIT_OBJECT_0 | WAIT_TIMEOUT => {}
            _ => return Ready::Closed,
        }
    }
}

/// [`wait`] for input that comes from a program or a file.
fn wait_for_pipe(input: HANDLE, until: Option<Instant>) -> Ready {
    // SAFETY: a handle of this process.
    if unsafe { GetFileType(input) } != FILE_TYPE_PIPE {
        return Ready::Yes;
    }
    loop {
        let mut waiting = 0;
        // SAFETY: only the count is asked for.
        if unsafe { PeekNamedPipe(input, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut waiting, std::ptr::null_mut()) } == 0 {
            // Its end can be read; anything else cannot.
            return if io::Error::last_os_error().raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) { Ready::Yes } else { Ready::Closed };
        }
        if waiting > 0 {
            return Ready::Yes;
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            return Ready::No;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// [`wait`] that may also end, with [`Ready::No`], when the window changes
/// its size.
pub fn wait_or_resize(timeout_ms: i32) -> Ready {
    wait(timeout_ms)
}

/// Read what was typed, waiting when there is nothing. 0 at the end.
pub fn read(buf: &mut [u8]) -> usize {
    if console_mode(std_handle(Stream::In)).is_none() {
        return io::Read::read(&mut io::stdin(), buf).unwrap_or(0);
    }
    if wait(-1) != Ready::Yes {
        return 0;
    }
    let mut typed = typed();
    let n = typed.bytes.len().min(buf.len());
    for (to, from) in buf.iter_mut().zip(typed.bytes.drain(..n)) {
        *to = from;
    }
    n
}

fn size_of(output: HANDLE) -> Option<(usize, usize)> {
    // SAFETY: plain data that the call fills.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    if unsafe { GetConsoleScreenBufferInfo(output, &mut info) } == 0 {
        return None;
    }
    // The window, not the buffer it scrolls over.
    let window = info.srWindow;
    let (cols, rows) = (i32::from(window.Right) - i32::from(window.Left) + 1, i32::from(window.Bottom) - i32::from(window.Top) + 1);
    (cols > 0 && rows > 0).then_some((cols as usize, rows as usize))
}

/// Columns and rows of the terminal behind a stream.
pub fn size(stream: Stream) -> Option<(usize, usize)> {
    match stream {
        // Only an output knows its size.
        Stream::In => None,
        out => size_of(std_handle(out)),
    }
}

/// [`size`] of the terminal this program was started from, with every
/// stream sent elsewhere.
pub fn size_of_console() -> Option<(usize, usize)> {
    use std::os::windows::io::AsRawHandle as _;
    let console = std::fs::OpenOptions::new().read(true).write(true).open("CONOUT$").ok()?;
    size_of(console.as_raw_handle())
}

/// Whether this process may use its terminal: Windows has no background
/// jobs that share one.
pub fn in_foreground() -> bool {
    true
}

/// Whether a shell could bring this program back after it stops: none can
/// on Windows.
pub fn can_suspend() -> bool {
    false
}

/// See [`can_suspend`].
pub fn suspend() {}

/// The settings of standard output and standard error before
/// [`prepare_output`], where it changed them; `u32::MAX` where it did not.
static BEFORE: [AtomicU32; 2] = [AtomicU32::new(u32::MAX), AtomicU32::new(u32::MAX)];

/// Make the console obey colors and cursor moves. Windows Terminal does so
/// by itself; the older console window has to be told.
pub fn prepare_output() {
    for (stream, before) in [Stream::Out, Stream::Err].into_iter().zip(&BEFORE) {
        let handle = std_handle(stream);
        let Some(mode) = console_mode(handle) else { continue };
        let wanted = mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        // SAFETY: a console handle and a number.
        if wanted != mode && unsafe { SetConsoleMode(handle, wanted) } != 0 {
            before.store(mode, Ordering::SeqCst);
        }
    }
}

/// Undo [`prepare_output`].
pub fn restore_output() {
    for (stream, before) in [Stream::Out, Stream::Err].into_iter().zip(&BEFORE).rev() {
        let mode = before.swap(u32::MAX, Ordering::SeqCst);
        if mode != u32::MAX {
            // SAFETY: as in `prepare_output`.
            unsafe { SetConsoleMode(std_handle(stream), mode) };
        }
    }
}

/// Why keys cannot be read one by one here, when they cannot: the windows of
/// Git Bash and Cygwin look like terminals and are pipes to Windows programs.
pub fn unusable() -> Option<&'static str> {
    (io::stdin().is_terminal() && console_mode(std_handle(Stream::In)).is_none())
        .then_some("This window passes no single keys to Windows programs. Start Meccha in Windows Terminal, PowerShell or cmd, or here with `winpty meccha`.")
}

/// End quietly when the reader of the output is gone (`… | head`), as
/// programs do on other systems. Rust reports it as a panic of `print!`.
pub fn die_on_broken_pipe() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.payload_as_str().is_some_and(|text| text.starts_with("failed printing to stdout")) {
            std::process::exit(141);
        }
        previous(info);
    }));
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationFile(file: HANDLE, status: *mut [usize; 2], info: *mut std::ffi::c_void, len: u32, class: i32) -> i32;
}

/// When the output goes into a pipe, call `gone` once its reader leaves.
pub fn when_reader_leaves(gone: fn()) {
    // FILE_PIPE_LOCAL_INFORMATION: ten numbers, the ninth its state.
    const LOCAL_INFORMATION: i32 = 24;
    const CLOSING: u32 = 4;
    fn state() -> Option<u32> {
        let mut info = [0u32; 10];
        let mut status = [0usize; 2];
        // SAFETY: places of the sizes given; other handles refuse.
        let rc = unsafe { NtQueryInformationFile(std_handle(Stream::Out), &mut status, info.as_mut_ptr().cast(), std::mem::size_of_val(&info) as u32, LOCAL_INFORMATION) };
        (rc >= 0).then_some(info[8])
    }
    // SAFETY: a handle of this process.
    if unsafe { GetFileType(std_handle(Stream::Out)) } != FILE_TYPE_PIPE || state().is_none() {
        return;
    }
    std::thread::spawn(move || loop {
        match state() {
            Some(CLOSING) => return gone(),
            Some(_) => std::thread::sleep(Duration::from_millis(250)),
            None => return,
        }
    });
}

/// Standard input and output for a program that is led over them, taken out
/// of everybody else's reach: whatever else reads finds nothing, whatever
/// else prints (a library, a command that was started) goes to standard error.
pub fn take_streams() -> io::Result<(std::fs::File, std::fs::File)> {
    use std::os::windows::io::{FromRawHandle as _, IntoRawHandle as _};
    let own = |stream| {
        let handle = std_handle(stream);
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::other("there is no standard input or output"));
        }
        // SAFETY: a handle of this process, which commands it starts no
        // longer get and which nobody else uses once it is replaced below.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            Ok(std::fs::File::from_raw_handle(handle))
        }
    };
    let (input, output) = (own(Stream::In)?, own(Stream::Out)?);
    let nothing = || std::fs::OpenOptions::new().read(true).write(true).open("NUL").map(|file| file.into_raw_handle());
    let errors = std_handle(Stream::Err);
    let elsewhere = if errors.is_null() || errors == INVALID_HANDLE_VALUE { nothing()? } else { errors };
    // SAFETY: handles that stay open until the end.
    let set = unsafe { SetStdHandle(STD_INPUT_HANDLE, nothing()?) != 0 && SetStdHandle(STD_OUTPUT_HANDLE, elsewhere) != 0 };
    if set { Ok((input, output)) } else { Err(io::Error::last_os_error()) }
}

/// Text a program printed: UTF-8, or line by line the code page that
/// Windows' own console programs still write.
pub fn decode(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    bytes
        .split_inclusive(|b| *b == b'\n')
        .map(|line| match std::str::from_utf8(line) {
            Ok(text) => text.to_string(),
            // Binary, or a character cut at the end of what was kept.
            Err(err) if line.contains(&0) || err.error_len().is_none() => String::from_utf8_lossy(line).into_owned(),
            Err(_) => from_console_page(line),
        })
        .collect()
}

fn from_console_page(line: &[u8]) -> String {
    // SAFETY: asks for the length, then fills a buffer of that length.
    unsafe {
        let len = MultiByteToWideChar(CP_OEMCP, 0, line.as_ptr(), line.len() as i32, std::ptr::null_mut(), 0);
        let mut out = vec![0u16; len.max(0) as usize];
        let len = MultiByteToWideChar(CP_OEMCP, 0, line.as_ptr(), line.len() as i32, out.as_mut_ptr(), out.len() as i32);
        if len <= 0 {
            return String::from_utf8_lossy(line).into_owned();
        }
        String::from_utf16_lossy(&out)
    }
}

/// Bytes to standard output now.
pub fn write(bytes: &[u8]) {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes).and_then(|()| out.flush());
}
