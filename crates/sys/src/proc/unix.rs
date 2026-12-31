use super::SpawnGroup;
use std::io;
use std::process::ExitStatus;

impl SpawnGroup for tokio::process::Command {
    type Child = tokio::process::Child;

    fn spawn_group(&mut self) -> io::Result<Self::Child> {
        self.process_group(0).spawn()
    }

    fn spawn_detached(&mut self) -> io::Result<Self::Child> {
        self.process_group(0).spawn()
    }
}

impl SpawnGroup for std::process::Command {
    type Child = std::process::Child;

    fn spawn_group(&mut self) -> io::Result<Self::Child> {
        use std::os::unix::process::CommandExt as _;
        self.process_group(0).spawn()
    }

    fn spawn_detached(&mut self) -> io::Result<Self::Child> {
        use std::os::unix::process::CommandExt as _;
        self.process_group(0).spawn()
    }
}

/// Start `command` as the first process of a session of its own: it has no
/// controlling terminal, so closing this one sends it nothing.
pub fn spawn_session(command: &mut std::process::Command) -> io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn()
}

/// Start `command` in its own group, able to receive [`interrupt`]. A
/// program started in the background by a script inherits an ignored SIGINT,
/// and an interpreter that inherits it can never be interrupted.
pub fn spawn_interruptible(command: &mut tokio::process::Command) -> io::Result<tokio::process::Child> {
    command.process_group(0);
    // SAFETY: `signal` is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    command.spawn()
}

/// Ctrl+C for one process.
pub fn interrupt(pid: i32) {
    // SAFETY: signals a process this program started.
    unsafe { libc::kill(pid, libc::SIGINT) };
}

/// End a process at once.
pub fn kill(pid: i32) {
    // SAFETY: signals the process given.
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

/// Ask a process to stop.
pub fn terminate(pid: i32) {
    // SAFETY: signals the process given.
    unsafe { libc::kill(pid, libc::SIGTERM) };
}

/// Hears [`terminate`] in the process it is meant for.
pub struct StopRequests(tokio::signal::unix::Signal);

impl StopRequests {
    pub fn listen() -> io::Result<Self> {
        Ok(Self(tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?))
    }

    pub async fn recv(&mut self) {
        self.0.recv().await;
    }
}

/// `(pid, parent pid, process group)` of every process, from `/proc` or,
/// where there is none, `ps`.
fn process_table() -> Vec<(i32, i32, i32)> {
    if let Ok(entries) = std::fs::read_dir("/proc") {
        let table: Vec<(i32, i32, i32)> = entries
            .flatten()
            .filter_map(|entry| {
                let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
                let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
                // `pid (comm) state ppid pgrp …`; comm may hold spaces and parens.
                let mut fields = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().skip(1);
                Some((pid, fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
            })
            .collect();
        if !table.is_empty() {
            return table;
        }
    }
    let Ok(out) = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid=,pgid="]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut nums = line.split_whitespace().map(|w| w.parse::<i32>().ok());
            Some((nums.next()??, nums.next()??, nums.next()??))
        })
        .collect()
}

/// Processes a command's group started that left it: descendants that
/// moved to a group of their own (`timeout`, `setsid`, job control) and are
/// not reached by signalling the group. Read before signalling anything,
/// while the parent links still lead back to the command.
fn escaped_descendants(pgid: i32, table: &[(i32, i32, i32)]) -> Vec<i32> {
    let mut tree: Vec<i32> = table.iter().filter(|(_, _, g)| *g == pgid).map(|(pid, _, _)| *pid).collect();
    let mut at = 0;
    while at < tree.len() {
        let parent = tree[at];
        for (pid, ppid, _) in table {
            if *ppid == parent && !tree.contains(pid) {
                tree.push(*pid);
            }
        }
        at += 1;
    }
    tree.into_iter().filter(|pid| table.iter().any(|(p, _, g)| p == pid && *g != pgid)).collect()
}

/// A group and what escaped it, as they were when looked up.
pub struct Tree {
    group: i32,
    escaped: Vec<i32>,
}

/// The trees of these groups, from one look at the process table.
pub fn trees(groups: &[i32]) -> Vec<Tree> {
    let table = process_table();
    groups.iter().map(|g| Tree { group: *g, escaped: escaped_descendants(*g, &table) }).collect()
}

impl Tree {
    fn signal(&self, signal: i32) {
        // SAFETY: signals the group and the processes it started.
        unsafe {
            libc::killpg(self.group, signal);
            for pid in &self.escaped {
                libc::kill(*pid, signal);
            }
        }
    }

    /// Ask all of it to stop.
    pub fn ask(&self) {
        self.signal(libc::SIGTERM);
    }

    pub fn kill(&self) {
        self.signal(libc::SIGKILL);
    }
}

/// The process exists and is not a zombie.
pub fn alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    let exists = unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    exists && stat_field(pid, 0).as_deref() != Some("Z")
}

/// A field of `/proc/<pid>/stat`, counted from the state (field 3).
fn stat_field(pid: i32, at: usize) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `pid (comm) state ppid …`; comm may hold spaces and parentheses.
    stat.get(stat.rfind(')')? + 1..)?.split_whitespace().nth(at).map(str::to_string)
}

/// When the process started, in clock ticks since boot (`/proc/<pid>/stat`
/// field 22). Together with the PID it names one process: a PID reused by
/// another program has a different start time.
#[cfg(not(target_os = "macos"))]
pub fn start_time(pid: i32) -> Option<u64> {
    stat_field(pid, 19)?.parse().ok()
}

/// When the process started, in microseconds. Together with the PID it names
/// one process: a PID reused by another program has a different start time.
#[cfg(target_os = "macos")]
pub fn start_time(pid: i32) -> Option<u64> {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: plain data, and a place of the size that is named for the answer.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    (got == size).then(|| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

pub fn parent(pid: i32) -> Option<i32> {
    stat_field(pid, 1)?.parse().ok()
}

/// The program a process runs, where the system tells.
pub fn program(pid: i32) -> Option<std::path::PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The process is between its start and its program. Whoever started it goes on
/// a moment before it has a memory of its own: until then it shares that of its
/// parent, and shows its variables. Then it has one in which nothing is laid
/// out yet: the place where its environment ends (field 51 of its stat) is 0.
/// An ended process has no memory at all (field 23). Of a process that may not
/// be looked into, like one of another user, the system always shows that 0.
#[cfg(target_os = "linux")]
fn starting(pid: i32) -> bool {
    const KCMP_VM: libc::c_int = 1;
    if stat_field(pid, 20).is_none_or(|size| size == "0") {
        return false;
    }
    // SAFETY: kcmp only compares two processes; where it is not allowed or not
    // known it says so, and they count as separate.
    let shares = parent(pid).is_some_and(|parent| unsafe { libc::syscall(libc::SYS_kcmp, pid, parent, KCMP_VM, 0, 0) } == 0);
    shares || stat_field(pid, 48).as_deref() == Some("0")
}

#[cfg(not(target_os = "linux"))]
fn starting(_: i32) -> bool {
    false
}

/// A variable in the environment a process was started with, where the
/// system tells.
pub fn variable(pid: i32, name: &str) -> Option<String> {
    let environ = format!("/proc/{pid}/environ");
    // Its start can take a while on a busy machine; one that is stuck in it is
    // not waited for longer, and one whose variables are refused not at all.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while starting(pid) && std::time::Instant::now() < until {
        std::fs::File::open(&environ).ok()?;
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let environ = std::fs::read(environ).ok()?;
    environ.split(|b| *b == 0).find_map(|var| String::from_utf8_lossy(var).strip_prefix(name)?.strip_prefix('=').map(str::to_string))
}

/// The signal that ended a process, if one did.
pub fn signal_of(status: &ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt as _;
    status.signal()
}

/// Why a program that ended with `status` crashed, where only the exit code
/// says so.
pub fn crash_of(_status: &ExitStatus) -> Option<String> {
    None
}

/// Our ends of two pipes into a program started with [`spawn_wired`].
pub type ToChild = tokio::net::unix::pipe::Sender;
pub type FromChild = tokio::net::unix::pipe::Receiver;

fn cloexec_pipe() -> io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::FromRawFd as _;
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: fds is a valid two-int buffer.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe() just returned these, and nothing else owns them.
    let (r, w) = unsafe { (std::os::fd::OwnedFd::from_raw_fd(fds[0]), std::os::fd::OwnedFd::from_raw_fd(fds[1])) };
    // Re-home both ends at fd >= 10 with close-on-exec, so neither can be
    // 3 or 4 (the targets of the child's dup2) and no other child inherits
    // them.
    Ok((dup_high(&r)?, dup_high(&w)?))
}

fn dup_high(fd: &std::os::fd::OwnedFd) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    // SAFETY: fcntl on an fd we own.
    let n = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 10) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: n is a fresh fd we now own.
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(n) })
}

/// Start `command` in its own group with two more pipes: it reads what we
/// send and writes what we receive. `tell` is given its ends (here always
/// file descriptors 3 and 4) to put in its arguments.
pub fn spawn_wired(command: &mut tokio::process::Command, tell: impl FnOnce(&mut tokio::process::Command, usize, usize)) -> io::Result<(tokio::process::Child, ToChild, FromChild)> {
    use std::os::fd::AsRawFd as _;
    let (theirs_in, to_child) = cloexec_pipe()?;
    let (from_child, theirs_out) = cloexec_pipe()?;
    let (child_in, child_out) = (theirs_in.as_raw_fd(), theirs_out.as_raw_fd());
    tell(command, 3, 4);
    // SAFETY: only async-signal-safe calls (dup2) between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(child_in, 3) < 0 || libc::dup2(child_out, 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn_group()?;
    // The child holds its copies now; ours must close so EOF means "it is
    // gone".
    drop(theirs_in);
    drop(theirs_out);
    Ok((child, ToChild::from_owned_fd(to_child)?, FromChild::from_owned_fd(from_child)?))
}

/// End what runs in a terminal the way closing it does.
pub fn hang_up(pgid: i32) {
    // SAFETY: a plain signal to a group.
    unsafe { libc::kill(-pgid, libc::SIGHUP) };
}

/// Whether anything of a group is left.
pub fn group_alive(group: i32) -> bool {
    // SAFETY: signal 0 only asks.
    group > 0 && (unsafe { libc::killpg(group, 0) } == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH))
}
