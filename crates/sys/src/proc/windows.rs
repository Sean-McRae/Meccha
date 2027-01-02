use super::SpawnGroup;
use crate::win::{wide, Handle};
use std::collections::BTreeSet;
use std::future::Future as _;
use std::io;
use std::os::windows::io::AsRawHandle as _;
use std::process::{ExitStatus, Stdio};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Console::{AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler, CTRL_C_EVENT};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetProcessTimes, OpenEventW, OpenProcess, QueryFullProcessImageNameW, SetEvent, TerminateProcess, WaitForSingleObject, CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW,
    CREATE_SUSPENDED, EVENT_MODIFY_STATE, INFINITE, PROCESS_NAME_WIN32, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    PROCESS_VM_READ,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
    fn NtQueryInformationProcess(process: HANDLE, class: i32, info: *mut std::ffi::c_void, len: u32, out: *mut u32) -> i32;
}

/// The exit code of a process that was stopped, as shells report SIGTERM.
const STOPPED: u32 = 143;

/// The jobs commands run in, by the id of their first process. Each is kept
/// while anything in it runs. Closing one stops what is left in it, which
/// Windows does for all of them when this process ends, however it ends.
static JOBS: Mutex<Vec<(i32, Handle)>> = Mutex::new(Vec::new());
/// Every id a job was made for. Once its job is empty there is nothing left
/// to stop, and the number may already be another program's.
static HAD_JOB: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

fn new_job() -> io::Result<Handle> {
    // SAFETY: an unnamed job, and a limit structure of the size given.
    unsafe {
        let job = Handle::new(CreateJobObjectW(std::ptr::null(), std::ptr::null())).ok_or_else(io::Error::last_os_error)?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limits) as u32;
        if SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }
}

/// What runs in the job of a command: each process with its program.
pub fn in_group(group: i32) -> Vec<(i32, String)> {
    const MOST: usize = 256;
    let mut room = vec![0usize; MOST + 1];
    {
        let jobs = JOBS.lock().unwrap_or_else(|p| p.into_inner());
        let Some((_, job)) = jobs.iter().find(|(pid, _)| *pid == group) else { return Vec::new() };
        // SAFETY: room for two counts of 32 bits and MOST ids, with its size.
        // More than fit are left out.
        unsafe { QueryInformationJobObject(job.0, JobObjectBasicProcessIdList, room.as_mut_ptr().cast(), std::mem::size_of_val(&room[..]) as u32, std::ptr::null_mut()) };
    }
    // The counts: how many there are, and how many are listed.
    // SAFETY: the first eight bytes of the same room.
    let listed = unsafe { *room.as_ptr().cast::<u32>().add(1) } as usize;
    let first = 8 / std::mem::size_of::<usize>();
    room[first..].iter().take(listed.min(MOST)).map(|pid| *pid as i32).filter_map(|pid| {
        let path = program(pid)?;
        Some((pid, path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))
    }).filter(|(_, name)| !name.eq_ignore_ascii_case("conhost.exe")).collect()
}

fn running_in(job: &Handle) -> u32 {
    // SAFETY: a structure of the size given.
    unsafe {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
        let size = std::mem::size_of_val(&info) as u32;
        // When it cannot be told, the job is kept.
        if QueryInformationJobObject(job.0, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) == 0 {
            return 1;
        }
        info.ActiveProcesses
    }
}

/// Put a process that has not run yet in a job of its own, and let it run:
/// nothing it starts can be outside the job.
fn adopt(pid: i32, process: HANDLE) -> io::Result<()> {
    if let Err(err) = put_in_job(pid, process) {
        // SAFETY: the process we just made; it never ran.
        unsafe { TerminateProcess(process, STOPPED) };
        return Err(err);
    }
    resume(process)
}

fn put_in_job(pid: i32, process: HANDLE) -> io::Result<()> {
    let job = new_job()?;
    // SAFETY: both handles are open.
    if unsafe { AssignProcessToJobObject(job.0, process) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut jobs = JOBS.lock().unwrap_or_else(|p| p.into_inner());
    jobs.retain(|(_, job)| running_in(job) > 0);
    jobs.push((pid, job));
    HAD_JOB.lock().unwrap_or_else(|p| p.into_inner()).insert(pid);
    Ok(())
}

fn resume(process: HANDLE) -> io::Result<()> {
    // SAFETY: a process this program started and owns the handle of.
    let status = unsafe { NtResumeProcess(process) };
    if status < 0 {
        unsafe { TerminateProcess(process, STOPPED) };
        return Err(io::Error::other(format!("the process could not be started (status {status:#x})")));
    }
    Ok(())
}

/// Commands get a console of their own that is not shown: they cannot write
/// over Meccha's screen, change its settings, or take its Ctrl+C.
const IN_GROUP: u32 = CREATE_NO_WINDOW | CREATE_SUSPENDED;

impl SpawnGroup for tokio::process::Command {
    type Child = tokio::process::Child;

    fn spawn_group(&mut self) -> io::Result<Self::Child> {
        let child = self.creation_flags(IN_GROUP).spawn()?;
        if let (Some(pid), Some(handle)) = (child.id(), child.raw_handle()) {
            adopt(pid as i32, handle)?;
        }
        Ok(child)
    }

    fn spawn_detached(&mut self) -> io::Result<Self::Child> {
        breaking_away(|flags| self.creation_flags(flags).spawn())
    }
}

impl SpawnGroup for std::process::Command {
    type Child = std::process::Child;

    fn spawn_group(&mut self) -> io::Result<Self::Child> {
        use std::os::windows::process::CommandExt as _;
        let mut child = self.creation_flags(IN_GROUP).spawn()?;
        if let Err(err) = adopt(child.id() as i32, child.as_raw_handle()) {
            let _ = child.wait();
            return Err(err);
        }
        Ok(child)
    }

    fn spawn_detached(&mut self) -> io::Result<Self::Child> {
        use std::os::windows::process::CommandExt as _;
        breaking_away(|flags| self.creation_flags(flags).spawn())
    }
}

/// Start a process outside the job this one may be in (a terminal's, a CI
/// runner's), or inside it when that job lets nobody out.
fn breaking_away<T>(mut spawn: impl FnMut(u32) -> io::Result<T>) -> io::Result<T> {
    keep_output();
    match spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB) {
        Err(err) if err.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => spawn(CREATE_NO_WINDOW),
        done => done,
    }
}

/// What outlives this program must not hold on to its input and output:
/// whoever reads them would wait for that process too. Windows hands a child
/// every handle marked for it, not only those it is given.
fn keep_output() {
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for name in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: only a mark on a handle this process has; a missing one is
        // refused. A child that is given it gets a copy.
        unsafe { SetHandleInformation(GetStdHandle(name), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Start `command` with a hidden console of its own: closing this terminal
/// does not reach it, and what it starts opens no windows.
pub fn spawn_session(command: &mut std::process::Command) -> io::Result<std::process::Child> {
    command.spawn_detached()
}

/// Start `command` in its own group, able to receive [`interrupt`].
pub fn spawn_interruptible(command: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    // Whoever started this program may have switched Ctrl+C off for it, and
    // what it starts inherits that.
    // SAFETY: no handler is passed, only the switch.
    unsafe { SetConsoleCtrlHandler(None, 0) };
    command.spawn_group()
}

/// The argument with which Meccha runs as the helper of [`interrupt`].
pub const INTERRUPT_ARG: &str = "__interrupt";

/// Ctrl+C for a process started with [`spawn_interruptible`]. Windows sends
/// it to a whole console, and only from inside it, so a second Meccha joins
/// that console for the moment it takes.
pub fn interrupt(pid: i32) {
    use std::os::windows::process::CommandExt as _;
    let Ok(exe) = std::env::current_exe() else { return };
    let mut helper = std::process::Command::new(exe);
    match HELPER.get() {
        Some(args) => helper.args(*args).env(INTERRUPT_ARG, pid.to_string()),
        None => helper.args([INTERRUPT_ARG, &pid.to_string()]),
    };
    let _ = helper.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

static HELPER: std::sync::OnceLock<&[&str]> = std::sync::OnceLock::new();

/// The arguments with which this program calls [`run_helper`], when it is not
/// Meccha but a test harness; the process is then named in the environment.
pub fn set_helper(args: &'static [&'static str]) {
    let _ = HELPER.set(args);
}

/// The helper of [`interrupt`]: called first in `main`, returns only when the
/// arguments are not a call for it.
pub fn run_helper() {
    let mut args = std::env::args().skip(1);
    let pid = match args.next().as_deref() == Some(INTERRUPT_ARG) {
        true => args.next(),
        false => HELPER.get().and_then(|_| std::env::var(INTERRUPT_ARG).ok()),
    };
    let Some(pid) = pid else { return };
    let pid = pid.parse::<u32>().unwrap_or(0);
    // SAFETY: console calls without pointers.
    let sent = pid != 0
        && unsafe {
            FreeConsole();
            AttachConsole(pid) != 0 && SetConsoleCtrlHandler(None, 1) != 0 && GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0
        };
    if sent {
        // The event is delivered by the console we are about to leave.
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::process::exit(i32::from(!sent));
}

fn open(pid: i32, rights: u32) -> Option<Handle> {
    if pid <= 0 {
        return None;
    }
    // SAFETY: opens by number; the handle is closed on drop.
    Handle::new(unsafe { OpenProcess(rights, 0, pid as u32) })
}

/// End a process at once.
pub fn kill(pid: i32) {
    if let Some(process) = open(pid, PROCESS_TERMINATE) {
        // SAFETY: an open handle with the right to do this.
        unsafe { TerminateProcess(process.0, STOPPED) };
    }
}

/// Close the windows of a program, as a person would, so that it can save
/// what it has. False when it has none.
pub fn close_windows(pid: i32) -> bool {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
    struct Search {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> windows_sys::core::BOOL {
        // SAFETY: the search below outlives the call that hands it here.
        let search = unsafe { &mut *(search as *mut Search) };
        let mut owner = 0;
        // SAFETY: a window the system just named, and a place for a number.
        unsafe {
            GetWindowThreadProcessId(window, &mut owner);
            if owner == search.pid && IsWindowVisible(window) != 0 && PostMessageW(window, WM_CLOSE, 0, 0) != 0 {
                search.found = true;
            }
        }
        1
    }
    let mut search = Search { pid: pid as u32, found: false };
    // SAFETY: `each` gets the search for the time of this call only.
    unsafe { EnumWindows(Some(each), &raw mut search as LPARAM) };
    search.found
}

/// Put the windows of a program behind all others, without a change of who
/// has the keyboard. The one the person is in stays.
pub fn send_behind(pid: i32) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible, SetWindowPos, HWND_BOTTOM, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    unsafe extern "system" fn each(window: HWND, pid: LPARAM) -> windows_sys::core::BOOL {
        let mut owner = 0;
        // SAFETY: a window the system just named, and a place for a number.
        unsafe {
            GetWindowThreadProcessId(window, &mut owner);
            if owner as LPARAM == pid && IsWindowVisible(window) != 0 && GetForegroundWindow() != window {
                SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
        1
    }
    // SAFETY: `each` is handed a number.
    unsafe { EnumWindows(Some(each), pid as LPARAM) };
}

/// The title of the window of this program that the person is in: it has the
/// keyboard.
pub fn in_front(pid: i32) -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId};
    let mut owner = 0;
    let mut title = [0u16; 1024];
    // SAFETY: a window or none, and places of the size they are said to have.
    unsafe {
        let window = GetForegroundWindow();
        GetWindowThreadProcessId(window, &mut owner);
        let n = if owner == pid as u32 { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) } else { return None };
        Some(String::from_utf16_lossy(&title[..n.max(0) as usize]))
    }
}

/// How long nobody has touched the keyboard or the mouse. None where the
/// system does not say.
pub fn untouched() -> Option<std::time::Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut last = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: a place of the size it says; the other takes nothing.
    let (known, now) = unsafe { (GetLastInputInfo(&mut last) != 0, GetTickCount()) };
    known.then(|| std::time::Duration::from_millis(now.wrapping_sub(last.dwTime) as u64))
}

/// Put the window a program works in over the others. Windows lets no program
/// take the keyboard from the one the person is in, so they keep it there.
pub fn bring_forward(pid: i32) {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetGUIThreadInfo, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetWindowPos, ShowWindow, GUITHREADINFO, HWND_NOTOPMOST, HWND_TOPMOST,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    };
    unsafe extern "system" fn each(window: HWND, pid: LPARAM) -> windows_sys::core::BOOL {
        let mut owner = 0;
        // SAFETY: a window the system just named, and a place for a number.
        let thread = unsafe { GetWindowThreadProcessId(window, &mut owner) };
        if owner as LPARAM != pid || unsafe { IsWindowVisible(window) } == 0 {
            return 1;
        }
        // SAFETY: all zeros is a value of it, but for its size.
        let mut on: GUITHREADINFO = unsafe { std::mem::zeroed() };
        on.cbSize = size_of::<GUITHREADINFO>() as u32;
        // SAFETY: the thread of that window, and a place of the size it says.
        let known = unsafe { GetGUIThreadInfo(thread, &mut on) } != 0 && !on.hwndActive.is_null();
        let window = if known { on.hwndActive } else { window };
        // SAFETY: a window of that program; one that is gone is an error.
        unsafe {
            if IsIconic(window) != 0 {
                ShowWindow(window, SW_SHOWNOACTIVATE);
            }
            for place in [HWND_TOPMOST, HWND_NOTOPMOST] {
                SetWindowPos(window, place, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
        0
    }
    // SAFETY: `each` is handed a number.
    unsafe { EnumWindows(Some(each), pid as LPARAM) };
}

fn stop_event(pid: u32) -> Vec<u16> {
    wide(format!(r"Local\meccha-stop-{pid}"))
}

/// Ask a process to stop: one that hears [`StopRequests`] does so in its own
/// time, any other ends.
pub fn terminate(pid: i32) {
    let name = stop_event(pid as u32);
    // SAFETY: a NUL-terminated name; the handle is closed on drop.
    match Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) }) {
        Some(event) => drop(unsafe { SetEvent(event.0) }),
        None => kill(pid),
    }
}

/// Hears [`terminate`] in the process it is meant for.
pub struct StopRequests(tokio::sync::mpsc::UnboundedReceiver<()>);

impl StopRequests {
    pub fn listen() -> io::Result<Self> {
        let name = stop_event(std::process::id());
        // SAFETY: a NUL-terminated name; resets itself when it is heard.
        let event = Handle::new(unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) }).ok_or_else(io::Error::last_os_error)?;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let event = &event;
            // SAFETY: the event is open for as long as this thread runs.
            while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 && tx.send(()).is_ok() {}
        });
        Ok(Self(rx))
    }

    pub async fn recv(&mut self) {
        if self.0.recv().await.is_none() {
            std::future::pending::<()>().await;
        }
    }
}

/// `(pid, parent pid)` of every process.
fn process_table() -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    // SAFETY: a snapshot we own, walked with an entry of the right size.
    unsafe {
        let Some(snapshot) = Handle::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)) else { return out };
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot.0, &mut entry);
        while more != 0 {
            out.push((entry.th32ProcessID as i32, entry.th32ParentProcessID as i32));
            more = Process32NextW(snapshot.0, &mut entry);
        }
    }
    out
}

/// A command and everything it started, as they were when looked up.
pub struct Tree {
    group: i32,
    /// Without a job (one from before a restart): the processes themselves,
    /// with their start times.
    members: Vec<(i32, Option<u64>)>,
}

/// The trees of these groups, from one look at the process table.
pub fn trees(groups: &[i32]) -> Vec<Tree> {
    let had_job = HAD_JOB.lock().unwrap_or_else(|p| p.into_inner());
    let mut table = None;
    groups
        .iter()
        .map(|group| {
            let members = if had_job.contains(group) { Vec::new() } else { descendants(*group, table.get_or_insert_with(process_table)) };
            Tree { group: *group, members }
        })
        .collect()
}

/// `root` and what it started, by parent links. Windows keeps the number of
/// a parent that is gone, and may give it to another process: a child is
/// one only when it is younger.
fn descendants(root: i32, table: &[(i32, i32)]) -> Vec<(i32, Option<u64>)> {
    if root <= 0 || !table.iter().any(|(pid, _)| *pid == root) {
        return Vec::new();
    }
    let mut tree = vec![(root, start_time(root))];
    let mut at = 0;
    while at < tree.len() {
        let (parent, born) = tree[at];
        for (pid, _) in table.iter().filter(|(pid, ppid)| *ppid == parent && *pid != parent) {
            let started = start_time(*pid);
            if started.is_some() && started >= born && !tree.iter().any(|(p, _)| p == pid) {
                tree.push((*pid, started));
            }
        }
        at += 1;
    }
    tree
}

impl Tree {
    /// Windows has no signal a program without a window hears: this stops
    /// it as [`Tree::kill`] does.
    pub fn ask(&self) {
        self.kill();
    }

    pub fn kill(&self) {
        for (_, job) in JOBS.lock().unwrap_or_else(|p| p.into_inner()).iter().filter(|(pid, _)| *pid == self.group) {
            // SAFETY: a job this process made.
            unsafe { TerminateJobObject(job.0, STOPPED) };
        }
        for (pid, started) in &self.members {
            if start_time(*pid) == *started {
                kill(*pid);
            }
        }
    }
}

/// The process exists and has not ended.
pub fn alive(pid: i32) -> bool {
    match open(pid, PROCESS_SYNCHRONIZE) {
        // SAFETY: an open handle; does not wait.
        Some(process) => unsafe { WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT },
        // Another user's: it is there, but not ours to open.
        None => pid > 0 && io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32),
    }
}

/// When the process started (100 ns steps). Together with the PID it names
/// one process: a PID reused by another program has a different start time.
pub fn start_time(pid: i32) -> Option<u64> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut times = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: an open handle and four places for the answers.
    if unsafe { GetProcessTimes(process.0, created, exited, kernel, user) } == 0 {
        return None;
    }
    Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

/// The process that started this one, unless it is gone and its number was
/// given to another.
pub fn parent(pid: i32) -> Option<i32> {
    let (_, parent) = process_table().into_iter().find(|(p, _)| *p == pid)?;
    (parent > 0 && start_time(parent)? <= start_time(pid)?).then_some(parent)
}

/// The program a process runs, where the system tells.
pub fn program(pid: i32) -> Option<std::path::PathBuf> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut buf = [0u16; 32768];
    let mut len = buf.len() as u32;
    // SAFETY: an open handle and a buffer with its length.
    if unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]).into())
}

/// The security id of the user a process runs as.
pub fn user(pid: i32) -> Option<String> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: an open handle and a place for the token.
    if unsafe { windows_sys::Win32::System::Threading::OpenProcessToken(process.0, windows_sys::Win32::Security::TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    crate::fs::token_user(&Handle::new(token)?)
}

/// A variable in the environment a process was started with, where the
/// system tells.
pub fn variable(pid: i32, name: &str) -> Option<String> {
    let text = started_with(pid, 0x80, 0x3f0, 8)?;
    text.split(|c| *c == 0).find_map(|var| String::from_utf16_lossy(var).strip_prefix(name)?.strip_prefix('=').map(str::to_string))
}

/// The processes of this user started with `text` in their command line.
pub fn started_as(text: &str) -> Vec<i32> {
    let said = |pid: i32| started_with(pid, 0x78, 0x70, 2).map(|line| String::from_utf16_lossy(&line));
    process_table().into_iter().map(|(pid, _)| pid).filter(|pid| said(*pid).is_some_and(|line| line.contains(text))).collect()
}

/// A text a process was started with, read from its memory, where Windows
/// keeps it: the address and the size (a number of `width` bytes) stand at
/// these places of the 64-bit RTL_USER_PROCESS_PARAMETERS.
fn started_with(pid: i32, address: usize, size: usize, width: usize) -> Option<Vec<u16>> {
    #[cfg(target_pointer_width = "64")]
    {
        // In the 64-bit PEB.
        const PARAMETERS: usize = 0x20;
        let process = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
        let read = |at: usize, into: &mut [u8]| {
            let mut got = 0;
            // SAFETY: the system checks the other process's addresses.
            unsafe { ReadProcessMemory(process.0, at as *const _, into.as_mut_ptr().cast(), into.len(), &mut got) != 0 && got == into.len() }
        };
        let number = |at: usize, width: usize| {
            let mut bytes = [0u8; 8];
            read(at, &mut bytes[..width]).then(|| usize::from_le_bytes(bytes))
        };
        // PROCESS_BASIC_INFORMATION: the PEB's address is its second word.
        let mut basic = [0usize; 6];
        // SAFETY: a buffer of the size given.
        if unsafe { NtQueryInformationProcess(process.0, 0, basic.as_mut_ptr().cast(), std::mem::size_of_val(&basic) as u32, std::ptr::null_mut()) } < 0 {
            return None;
        }
        let parameters = number(basic[1].checked_add(PARAMETERS)?, 8)?;
        let (start, size) = (number(parameters.checked_add(address)?, 8)?, number(parameters.checked_add(size)?, width)?);
        let mut bytes = vec![0u8; size.min(4 << 20)];
        if !read(start, &mut bytes) {
            return None;
        }
        Some(bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
    }
    #[cfg(not(target_pointer_width = "64"))]
    {
        let _ = (pid, address, size, width);
        None
    }
}

/// The signal that ended a process: Windows has none.
pub fn signal_of(_status: &ExitStatus) -> Option<i32> {
    None
}

/// Why a program that ended with `status` crashed, where only the exit code
/// says so.
pub fn crash_of(status: &ExitStatus) -> Option<String> {
    let code = status.code()? as u32;
    let what = match code {
        0xc000_0005 => "access violation",
        0xc000_00fd => "stack overflow",
        0xc000_0017 => "out of memory",
        0xc000_001d => "illegal instruction",
        0xc000_0094 => "division by zero",
        0xc000_0135 => "a DLL it needs was not found",
        0xc000_0139 => "a function it needs is missing from a DLL",
        0xc000_013a => "interrupted by Ctrl+C",
        0xc000_0374 => "heap corruption",
        0xc000_0409 => "it aborted itself (stack buffer overrun or abort)",
        _ => return None,
    };
    Some(format!("{what} ({code:#010x})"))
}

/// Our ends of two pipes into a program started with [`spawn_wired`].
pub type ToChild = tokio::net::windows::named_pipe::NamedPipeServer;
pub type FromChild = tokio::net::windows::named_pipe::NamedPipeServer;

/// A pipe whose far end a child inherits.
fn inherited_pipe(child_reads: bool) -> io::Result<(tokio::net::windows::named_pipe::NamedPipeServer, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(r"\\.\pipe\meccha-child-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let ours = tokio::net::windows::named_pipe::ServerOptions::new()
        .access_inbound(!child_reads)
        .access_outbound(child_reads)
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(&name)?;
    let theirs = std::fs::OpenOptions::new().read(child_reads).write(!child_reads).open(&name)?;
    // SAFETY: a handle we own.
    if unsafe { SetHandleInformation(theirs.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // The far end is open, so this is done at once; without it nothing is
    // ever reported as readable.
    let connected = std::pin::pin!(ours.connect()).as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
    if let std::task::Poll::Ready(Err(err)) = connected {
        return Err(err);
    }
    Ok((ours, theirs))
}

/// Start `command` in its own group with two more pipes: it reads what we
/// send and writes what we receive. `tell` is given its ends (inherited
/// handles) to put in its arguments.
pub fn spawn_wired(command: &mut tokio::process::Command, tell: impl FnOnce(&mut tokio::process::Command, usize, usize)) -> io::Result<(tokio::process::Child, ToChild, FromChild)> {
    let (to_child, theirs_in) = inherited_pipe(true)?;
    let (from_child, theirs_out) = inherited_pipe(false)?;
    tell(command, theirs_in.as_raw_handle() as usize, theirs_out.as_raw_handle() as usize);
    let child = command.spawn_group()?;
    // Ours close here, so the end of the pipe means "it is gone".
    Ok((child, to_child, from_child))
}

/// End what runs in a terminal the way closing it does.
pub fn hang_up(pid: i32) {
    super::kill_group(pid);
}

/// Make a group of a process something else started; what it starts from
/// here on belongs to it.
pub fn group_from(pid: i32) {
    use windows_sys::Win32::System::Threading::{PROCESS_SET_QUOTA, PROCESS_TERMINATE};
    if let Some(process) = open(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE) {
        let _ = put_in_job(pid, process.0);
    }
}

/// The processes running this program.
pub fn running(exe: &std::path::Path) -> Vec<i32> {
    process_table().into_iter().map(|(pid, _)| pid).filter(|pid| program(*pid).as_deref() == Some(exe)).collect()
}

/// Whether anything of a group is left.
pub fn group_alive(group: i32) -> bool {
    if let Some((_, job)) = JOBS.lock().unwrap_or_else(|p| p.into_inner()).iter().find(|(pid, _)| *pid == group) {
        return running_in(job) > 0;
    }
    // One without a job (from before a restart, or meant to outlive this
    // program) is told by its first process.
    !HAD_JOB.lock().unwrap_or_else(|p| p.into_inner()).contains(&group) && alive(group)
}
