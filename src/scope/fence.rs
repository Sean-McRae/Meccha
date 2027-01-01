//! The fence around commands that try a system: what they really connect to
//! is looked at when they connect, so neither a scan, a script nor a name
//! that leads elsewhere gets past, and an address that is only a payload
//! troubles nobody.
//!
//! Linux: `meccha __scope <json> -- program args…` starts the program under
//! a filter that hands every connection to a watcher (seccomp user
//! notification; no root, nothing installed). A process can have only one
//! such filter, and under WSL each has one from the start: there the
//! watcher follows the program instead (ptrace). Addresses on the web pass;
//! this machine and its network only where they are a target, or a service
//! the work started itself. Elsewhere the call is judged by its words
//! ([`super::aims`]).

use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

pub const HELPER_ARG: &str = "__scope";

/// Services on this machine: their ports, and their sockets in the file
/// system (a container engine, a terminal multiplexer, the desktop).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listening {
    pub tcp: Vec<u16>,
    pub udp: Vec<u16>,
    #[serde(default)]
    pub sockets: Vec<String>,
}

impl Listening {
    /// Something listens on `port` now that did not before: the work's own.
    pub fn own(&self, port: u16) -> bool {
        !self.tcp.contains(&port) && ports().tcp.contains(&port)
    }
}

pub fn listening() -> Listening {
    Listening { sockets: sockets(), ..ports() }
}

/// Whether something listens on `port` of this machine, seen without
/// knocking at it; where that cannot be seen, it does.
pub fn taken(port: u16) -> bool {
    let tcp = ports().tcp;
    tcp.is_empty() || tcp.contains(&port)
}

/// Names of the sockets that take connections or messages; one without a
/// file begins with `@`.
fn sockets() -> Vec<String> {
    let text = std::fs::read("/proc/net/unix").unwrap_or_default();
    // Address, count, protocol, flags, type, state, number, name.
    let name = |line: &str| {
        let mut rest = line;
        let mut columns = [""; 7];
        for column in &mut columns {
            (*column, rest) = rest.trim_start().split_once(' ')?;
        }
        (!rest.is_empty() && (columns[3] == "00010000" || columns[4] == "0002")).then(|| rest.to_string())
    };
    let mut names: Vec<String> = String::from_utf8_lossy(&text).lines().skip(1).filter_map(name).collect();
    names.sort_unstable();
    names.dedup();
    names
}

#[cfg(target_os = "linux")]
fn ports() -> Listening {
    // `local_address` is the second column, the state the fourth: 0A
    // listens; UDP has no such state, a bound socket shows 07.
    let ports = |files: [&str; 2], state: &str| {
        let mut out: Vec<u16> = files
            .iter()
            .filter_map(|f| std::fs::read_to_string(f).ok())
            .flat_map(|text| {
                text.lines()
                    .skip(1)
                    .filter_map(|line| {
                        let mut columns = line.split_whitespace().skip(1);
                        let local = columns.next()?;
                        (columns.nth(1)? == state).then(|| u16::from_str_radix(local.rsplit(':').next()?, 16).ok()).flatten()
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    };
    Listening { tcp: ports(["/proc/net/tcp", "/proc/net/tcp6"], "0A"), udp: ports(["/proc/net/udp", "/proc/net/udp6"], "07"), sockets: Vec::new() }
}

#[cfg(not(target_os = "linux"))]
fn ports() -> Listening {
    let text = std::process::Command::new("netstat").arg("-an").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let mut tcp: Vec<u16> = text
        .lines()
        .filter(|l| l.to_ascii_uppercase().contains("LISTEN"))
        .filter_map(|l| l.split_whitespace().find(|w| w.contains([':', '.']) && w.ends_with(|c: char| c.is_ascii_digit()))?.rsplit([':', '.']).next()?.parse().ok())
        .collect();
    tcp.sort_unstable();
    tcp.dedup();
    Listening { tcp, ..Default::default() }
}

/// Where the watcher writes what it refused.
pub fn list(session_dir: &Path) -> PathBuf {
    session_dir.join("scope-refused.txt")
}

/// What may be reached: told to the watcher, and to the sandbox's proxy,
/// which connects in the place of a command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    /// Addresses that may be reached; no port: all of them.
    pub allow: Vec<(IpAddr, Option<u16>)>,
    /// The same by name, for who connects by name.
    #[serde(default)]
    pub names: Vec<(String, Option<u16>)>,
    pub before: Listening,
    pub list: PathBuf,
    /// Follow the program, also where it could be done without.
    #[serde(default)]
    pub follow: bool,
    /// The web is closed too, and every service of this machine that takes
    /// orders through a socket: for commands nobody is asked about.
    #[serde(default)]
    pub closed: bool,
}

/// How connections are watched on this system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Notified,
    Followed,
}

/// `None` when they cannot be. Tried once, with a real program: a kernel
/// that knows the calls may still refuse them here.
pub fn how() -> Option<How> {
    // The program is the test harness then, which would run every test with
    // "how" in its name while all that ask here wait for it.
    if cfg!(test) {
        return None;
    }
    static HOW: std::sync::OnceLock<Option<How>> = std::sync::OnceLock::new();
    *HOW.get_or_init(|| tried(&crate::tools::sandbox::helper_exe()))
}

pub fn works() -> bool {
    how().is_some()
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub fn tried(_helper: &str) -> Option<How> {
    None
}

/// What `helper` reports from behind its own fence.
#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub fn tried(helper: &str) -> Option<How> {
    let out = std::process::Command::new(helper).args([HELPER_ARG, "how"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    match String::from_utf8_lossy(&out.stdout).trim() {
        "notified" => Some(How::Notified),
        "followed" => Some(How::Followed),
        _ => None,
    }
}

/// Whether what `command` starts is watched. Root rights cannot be had
/// behind the fence, and a program that is followed cannot be followed by a
/// second one; such a command is judged by its words alone.
pub fn holds(command: &str) -> bool {
    let Some(how) = how() else { return false };
    !crate::shell::loose_words(command).iter().any(|w| w == "sudo" || how == How::Followed && matches!(w.as_str(), "gdb" | "strace" | "ltrace" | "rr" | "lldb"))
}

/// What may be reached now, `None` when nothing is being tried.
pub fn rules(ctx: &crate::tools::ToolContext) -> Option<Rules> {
    let scope = ctx.state.scope.current()?;
    let mut allow: Vec<(IpAddr, Option<u16>)> = Vec::new();
    let open = || scope.targets.iter().chain(&scope.used);
    for target in open() {
        if super::loopback(&target.host) {
            allow.push((IpAddr::from([127, 0, 0, 1]), target.port));
        }
        allow.extend(target.ips.iter().map(|ip| (*ip, target.port)));
    }
    let names = open().map(|t| (t.host.clone(), t.port)).collect();
    Some(Rules { allow, names, before: scope.before.clone(), list: list(&ctx.session_dir), follow: false, closed: false })
}

/// `program args…` behind the fence that lets nothing through but the target
/// and what the work started itself.
pub fn close(ctx: &crate::tools::ToolContext, wrapped: &mut crate::tools::sandbox::Wrapped) {
    let nothing = || Rules { allow: Vec::new(), names: Vec::new(), before: listening(), list: list(&ctx.session_dir), follow: false, closed: true };
    let _ = std::fs::create_dir_all(&ctx.session_dir);
    enclose(&Rules { closed: true, follow: how() == Some(How::Followed), ..rules(ctx).unwrap_or_else(nothing) }, wrapped);
}

fn enclose(rules: &Rules, wrapped: &mut crate::tools::sandbox::Wrapped) {
    let mut args = vec![HELPER_ARG.to_string(), serde_json::to_string(rules).unwrap_or_default(), "--".to_string(), std::mem::take(&mut wrapped.program)];
    args.append(&mut wrapped.args);
    wrapped.program = crate::tools::sandbox::helper_exe();
    wrapped.args = args;
}

/// Whether the closed fence holds around `sandbox` on this system: tried with
/// a program that knocks at a service of ours, and must be turned away there.
pub fn proved(sandbox: &crate::tools::sandbox::Policy) -> bool {
    let Some(how) = how() else { return false };
    let Ok(open) = std::net::TcpListener::bind(("127.0.0.1", 0)) else { return false };
    let Ok(port) = open.local_addr().map(|a| a.port()) else { return false };
    let knock = [crate::tools::sandbox::helper_exe(), HELPER_ARG.into(), "knock".into(), port.to_string()];
    let mut wrapped = crate::tools::sandbox::wrap(Some(sandbox), &knock, crate::tools::sandbox::Tty::No, None);
    let before = Listening { tcp: vec![port], ..Default::default() };
    enclose(&Rules { allow: Vec::new(), names: Vec::new(), before, list: "/dev/null".into(), follow: how == How::Followed, closed: true }, &mut wrapped);
    let run = std::process::Command::new(&wrapped.program).args(&wrapped.args).envs(wrapped.env.iter().cloned()).stdin(std::process::Stdio::null()).output();
    run.is_ok_and(|out| out.status.code() == Some(7))
}

/// `program args…` behind the fence, when something is being tried.
pub fn around(ctx: &crate::tools::ToolContext, command: Option<&str>, wrapped: &mut crate::tools::sandbox::Wrapped) {
    let Some(mut rules) = rules(ctx).filter(|_| holds(command.unwrap_or(""))) else { return };
    // The way out to the web may be a proxy on this machine.
    for name in ["http_proxy", "https_proxy", "all_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        let set = wrapped.env.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()).or_else(|| std::env::var(name).ok());
        if let Some(proxy) = set.and_then(|v| super::Target::read(&v)) {
            let ip = if super::loopback(&proxy.host) { Some(IpAddr::from([127, 0, 0, 1])) } else { proxy.host.parse().ok() };
            rules.allow.extend(ip.map(|ip| (ip, proxy.port)));
        }
    }
    rules.follow = how() == Some(How::Followed);
    let _ = std::fs::create_dir_all(&ctx.session_dir);
    enclose(&rules, wrapped);
}

/// Why a connection is not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Nothing this system knows of listens there: closed, or a service
    /// outside it (a container, the host of this machine).
    Closed,
    /// Somebody else's.
    Theirs,
}

/// This machine or its network.
pub fn near(ip: IpAddr) -> bool {
    crate::security::egress::private_kind(ip).is_some()
}

impl Rules {
    /// `ip` at `port` is a target.
    pub fn allows(&self, ip: IpAddr, port: u16) -> bool {
        self.allow.iter().any(|(a, p)| (*a == ip || super::is_loopback(ip) && super::is_loopback(*a)) && p.is_none_or(|p| p == port))
    }

    /// `host` at `port` is a target, or lies under its name.
    pub fn calls(&self, host: &str, port: u16) -> bool {
        self.names.iter().any(|(name, p)| crate::security::egress::domain_matches(host, name.trim_start_matches("www.")) && p.is_none_or(|p| p == port))
    }

    /// `None`: it may go.
    pub fn judge(&self, ip: IpAddr, port: u16, udp: bool) -> Option<Refusal> {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            _ => ip,
        };
        if self.allows(ip, port) || !near(ip) && !self.closed {
            return None;
        }
        if !super::is_loopback(ip) {
            return Some(Refusal::Theirs);
        }
        let now = ports();
        let (before, now) = if udp { (&self.before.udp, &now.udp) } else { (&self.before.tcp, &now.tcp) };
        match (now.contains(&port), before.contains(&port)) {
            (true, false) => None,
            (false, false) => Some(Refusal::Closed),
            _ => Some(Refusal::Theirs),
        }
    }

    /// The same as the error a program gets.
    #[cfg(target_os = "linux")]
    fn refuses(&self, ip: IpAddr, port: u16, udp: bool) -> Option<i32> {
        // Names have to be looked up; behind the closed fence what is asked
        // for a name could carry anything out.
        if port == 53 && !self.closed {
            return None;
        }
        self.judge(ip, port, udp).map(|why| if why == Refusal::Closed { libc::ECONNREFUSED } else { libc::EACCES })
    }

    /// The socket was made by the work itself. `name` as the program gave
    /// it, `real` without links.
    #[cfg(target_os = "linux")]
    fn own_socket(&self, name: &str, real: &str) -> bool {
        let now = sockets();
        [name, real].iter().any(|n| now.iter().any(|s| s == n)) && ![name, real].iter().any(|n| self.before.sockets.iter().any(|s| s == n))
    }

    /// For the note after the command. That the web is closed is said there
    /// anyway.
    pub fn tell(&self, place: std::net::SocketAddr) {
        use std::io::Write;
        if !near(place.ip()) {
            return;
        }
        if let Ok(mut list) = std::fs::OpenOptions::new().create(true).append(true).open(&self.list) {
            let _ = list.write_all(format!("{place}\n").as_bytes());
        }
    }
}

#[cfg(not(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub fn run_helper(_args: &[String]) -> i32 {
    eprintln!("meccha scope: not available on this system; the command was not run");
    126
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub use linux::run_helper;

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
mod linux {
    use super::Rules;
    use std::collections::BTreeSet;
    use std::net::{IpAddr, SocketAddr};

    const SET_MODE_FILTER: libc::c_ulong = 1;
    const NEW_LISTENER: libc::c_ulong = 1 << 3;
    const RET_ALLOW: u32 = 0x7fff_0000;
    const RET_USER_NOTIF: u32 = 0x7fc0_0000;
    const RET_TRACE: u32 = 0x7ff0_0000;
    /// Said instead of a listener's number: follow me.
    const FOLLOW: i32 = -2;
    const FLAG_CONTINUE: u32 = 1;
    const IOCTL_RECV: u64 = 0xc050_2100;
    const IOCTL_SEND: u64 = 0xc018_2101;
    const IOCTL_ID_VALID: u64 = 0x4008_2102;
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Call {
        id: u64,
        pid: u32,
        flags: u32,
        nr: i32,
        arch: u32,
        ip: u64,
        args: [u64; 6],
    }

    #[repr(C)]
    struct Answer {
        id: u64,
        val: i64,
        error: i32,
        flags: u32,
    }

    /// Hands `connect`, and `sendto` with an address, to the watcher.
    fn filter(hand_over: u32) -> Vec<libc::sock_filter> {
        let load = |k| libc::sock_filter { code: 0x20, jt: 0, jf: 0, k };
        let is = |k, jt, jf| libc::sock_filter { code: 0x15, jt, jf, k };
        let ret = |k| libc::sock_filter { code: 0x06, jt: 0, jf: 0, k };
        vec![
            load(4),
            is(ARCH, 0, 7),
            load(0),
            is(libc::SYS_connect as u32, 6, 0),
            is(libc::SYS_sendto as u32, 0, 4),
            load(48),
            is(0, 0, 3),
            load(52),
            is(0, 0, 1),
            ret(RET_ALLOW),
            ret(hand_over),
        ]
    }

    /// `meccha __scope <rules> -- program args…`
    /// Which way works here: each is tried with a program that connects to
    /// a port of its own, which must be refused, and ends.
    fn how() -> i32 {
        let dir = std::env::temp_dir().join(format!("meccha-scope-{}", std::process::id()));
        if std::fs::create_dir(&dir).is_err() {
            return 1;
        }
        let refused = |follow| {
            let list = dir.join(if follow { "followed" } else { "notified" });
            let Ok(open) = std::net::TcpListener::bind(("127.0.0.1", 0)) else { return false };
            let port = open.local_addr().map(|a| a.port()).unwrap_or(0);
            let rules = Rules { allow: Vec::new(), names: Vec::new(), before: super::Listening { tcp: vec![port], ..Default::default() }, list: list.clone(), follow, closed: false };
            let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let args = [serde_json::to_string(&rules).unwrap_or_default(), "--".into(), me, super::HELPER_ARG.into(), "knock".into(), port.to_string()];
            run_helper(&args) == 7 && std::fs::read_to_string(&list).is_ok_and(|l| l.contains(&format!(":{port}\n")))
        };
        let how = if refused(false) { "notified" } else if refused(true) { "followed" } else { "neither" };
        let _ = std::fs::remove_dir_all(&dir);
        println!("{how}");
        0
    }

    pub fn run_helper(args: &[String]) -> i32 {
        match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["how"] => return how(),
            ["knock", port] => {
                let refused = std::net::TcpStream::connect(("127.0.0.1", port.parse().unwrap_or(0))).is_err_and(|e| e.raw_os_error() == Some(libc::EACCES));
                return if refused { 7 } else { 0 };
            }
            _ => {}
        }
        let rules: Option<Rules> = args.first().and_then(|r| serde_json::from_str(r).ok());
        let (Some(rules), Some("--"), true) = (rules, args.get(1).map(String::as_str), args.len() > 2) else {
            eprintln!("meccha scope: usage: meccha {} <rules> -- program [args…]", super::HELPER_ARG);
            return 125;
        };
        // This process waits for the program and passes its end on. The
        // watcher between them stays for what the program leaves running.
        let (mut result, mut fence) = ([0i32; 2], [0i32; 2]);
        // SAFETY: this program has one thread here, so what follows a fork
        // may do anything; every descriptor is this function's own.
        unsafe {
            if libc::pipe2(result.as_mut_ptr(), libc::O_CLOEXEC) != 0 || libc::pipe2(fence.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
                eprintln!("meccha scope: {}; the command was not run", std::io::Error::last_os_error());
                return 126;
            }
            match libc::fork() {
                -1 => {
                    eprintln!("meccha scope: {}; the command was not run", std::io::Error::last_os_error());
                    126
                }
                0 => {
                    libc::close(result[0]);
                    libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
                    let mut ready = [0i32; 2];
                    if libc::pipe2(ready.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
                        libc::_exit(126);
                    }
                    match libc::fork() {
                        -1 => libc::_exit(126),
                        0 => {
                            libc::close(ready[1]);
                            program(&args[2..], rules.follow, fence[1], ready[0])
                        }
                        child => {
                            libc::close(ready[0]);
                            libc::close(fence[1]);
                            watch(&rules, child, fence[0], ready[1], result[1])
                        }
                    }
                }
                watcher => {
                    libc::close(result[1]);
                    libc::close(fence[0]);
                    libc::close(fence[1]);
                    let mut status = 0i32;
                    let whole = std::mem::size_of::<i32>() as isize;
                    let mut n;
                    loop {
                        n = libc::read(result[0], (&mut status as *mut i32).cast(), whole as usize);
                        if n >= 0 || *libc::__errno_location() != libc::EINTR {
                            break;
                        }
                    }
                    if n != whole {
                        let mut end = 0;
                        libc::waitpid(watcher, &mut end, 0);
                        eprintln!("meccha scope: the watcher ended early; the command was stopped");
                        return 126;
                    }
                    if libc::WIFSIGNALED(status) {
                        // End the way the program did.
                        let signal = libc::WTERMSIG(status);
                        libc::signal(signal, libc::SIG_DFL);
                        libc::kill(libc::getpid(), signal);
                        return 128 + signal;
                    }
                    libc::WEXITSTATUS(status)
                }
            }
        }
    }

    /// Put the filter on this process, hand its listener over, become the
    /// program.
    unsafe fn program(argv: &[String], follow: bool, fence: i32, ready: i32) -> ! {
        let mut ops = filter(if follow { RET_TRACE } else { RET_USER_NOTIF });
        let prog = libc::sock_fprog { len: ops.len() as u16, filter: ops.as_mut_ptr() };
        let flags = if follow { 0 } else { NEW_LISTENER };
        let mut listener = if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0 { libc::syscall(libc::SYS_seccomp, SET_MODE_FILTER, flags, &prog as *const libc::sock_fprog) as i32 } else { -1 };
        if listener < 0 {
            eprintln!("meccha scope: {}; the command was not run", std::io::Error::last_os_error());
        } else if follow {
            listener = FOLLOW;
        }
        libc::write(fence, (&listener as *const i32).cast(), 4);
        let mut go = 0u8;
        // Nothing starts unwatched.
        if listener == -1 || libc::read(ready, (&mut go as *mut u8).cast(), 1) != 1 {
            libc::_exit(126);
        }
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&argv[0]).args(&argv[1..]).exec();
        eprintln!("meccha scope: {}: {err}", argv[0]);
        libc::_exit(127)
    }

    unsafe fn watch(rules: &Rules, child: i32, fence: i32, ready: i32, result: i32) -> ! {
        // Its own session, so what stops the program's group leaves the
        // watcher to those that go on; and none of its streams, or whoever
        // reads them would wait for this process too.
        libc::setsid();
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        for fd in 0..3 {
            libc::dup2(null, fd);
        }
        let mut number = -1i32;
        libc::read(fence, (&mut number as *mut i32).cast(), 4);
        let pidfd = libc::syscall(libc::SYS_pidfd_open, child, 0) as i32;
        let listener = if number == FOLLOW && pidfd >= 0 {
            follow(child)
        } else if number >= 0 && pidfd >= 0 {
            libc::syscall(libc::SYS_pidfd_getfd, pidfd, number, 0) as i32
        } else {
            -1
        };
        if listener < 0 {
            libc::kill(child, libc::SIGKILL);
            libc::_exit(126);
        }
        libc::write(ready, c"g".as_ptr().cast(), 1);
        libc::close(ready);
        let mut told = BTreeSet::new();
        let (mut running, mut watched) = (true, true);
        loop {
            let mut fds = [
                libc::pollfd { fd: if watched { listener } else { -1 }, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: if running { pidfd } else { -1 }, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: if running { result } else { -1 }, events: 0, revents: 0 },
            ];
            libc::poll(fds.as_mut_ptr(), 3, 1000);
            // Whoever waited for the program is gone: so is the program.
            if fds[2].revents & libc::POLLERR != 0 {
                libc::kill(child, libc::SIGKILL);
            }
            if number == FOLLOW {
                // Only says that there is something to wait for, below.
                let mut told = [0u8; 128];
                while libc::read(listener, told.as_mut_ptr().cast(), told.len()) > 0 {}
            } else if fds[0].revents & libc::POLLIN != 0 {
                hear(rules, listener, &mut told);
            } else if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                watched = false;
            }
            let any = loop {
                let mut status = 0;
                let ended = libc::waitpid(-1, &mut status, libc::WNOHANG | libc::__WALL);
                if ended <= 0 {
                    // It takes in whatever the program leaves behind, so no
                    // child is nobody left.
                    break ended == 0;
                }
                if libc::WIFSTOPPED(status) {
                    step(rules, ended, status, &mut told);
                    continue;
                }
                if ended == child {
                    libc::write(result, (&status as *const i32).cast(), 4);
                    libc::close(result);
                    running = false;
                }
            };
            if !running && (!watched || !any) {
                libc::_exit(0);
            }
        }
    }

    unsafe fn hear(rules: &Rules, listener: i32, told: &mut BTreeSet<String>) {
        let mut call = Call::default();
        if libc::ioctl(listener, IOCTL_RECV as _, &mut call as *mut Call) != 0 {
            return;
        }
        let udp = i64::from(call.nr) == libc::SYS_sendto as i64;
        let (at, len) = if udp { (call.args[4], call.args[5]) } else { (call.args[1], call.args[2]) };
        let refused = refused(rules, call.pid, at, len, udp);
        // The process may be gone, and its number somebody else's.
        if libc::ioctl(listener, IOCTL_ID_VALID as _, &call.id as *const u64) != 0 {
            return;
        }
        let answer = match refused {
            None => Answer { id: call.id, val: 0, error: 0, flags: FLAG_CONTINUE },
            Some((error, place)) => {
                tell(rules, place, error, told);
                Answer { id: call.id, val: 0, error: -error, flags: 0 }
            }
        };
        libc::ioctl(listener, IOCTL_SEND as _, &answer as *const Answer);
    }

    /// For the note after the command: what is there and was held back. Where
    /// nothing listens, "refused" is the whole truth and needs no note.
    fn tell(rules: &Rules, place: Option<SocketAddr>, error: i32, told: &mut BTreeSet<String>) {
        let Some(place) = place.filter(|_| error != libc::ECONNREFUSED) else { return };
        if told.insert(place.to_string()) {
            rules.tell(place);
        }
    }

    /// Follow `child` and all it starts. What comes back can be polled: it
    /// is readable when one of them has stopped or ended.
    unsafe fn follow(child: i32) -> i32 {
        let mut ends: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut ends);
        libc::sigaddset(&mut ends, libc::SIGCHLD);
        libc::sigprocmask(libc::SIG_BLOCK, &ends, std::ptr::null_mut());
        let signals = libc::signalfd(-1, &ends, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        let all = libc::PTRACE_O_TRACESECCOMP | libc::PTRACE_O_TRACEFORK | libc::PTRACE_O_TRACEVFORK | libc::PTRACE_O_TRACECLONE;
        if signals < 0 || libc::ptrace(libc::PTRACE_SEIZE, child, 0 as libc::c_long, all as libc::c_long) != 0 {
            return -1;
        }
        signals
    }

    /// One that is followed has stopped: look at what it is about to do if
    /// it connects, and let it go on.
    unsafe fn step(rules: &Rules, pid: i32, status: i32, told: &mut BTreeSet<String>) {
        let signal = libc::WSTOPSIG(status);
        let go = |request: libc::c_uint, signal: i32| {
            libc::ptrace(request as _, pid, 0 as libc::c_long, signal as libc::c_long);
        };
        match status >> 16 {
            0 => go(libc::PTRACE_CONT as _, signal),
            libc::PTRACE_EVENT_SECCOMP => {
                if let Some((error, place)) = refusal(rules, pid) {
                    tell(rules, place, error, told);
                    // A call that cannot be turned away is not made at all.
                    if !turn_away(pid, error) {
                        libc::kill(pid, libc::SIGKILL);
                    }
                }
                go(libc::PTRACE_CONT as _, 0);
            }
            // Stopped by the person or the shell: it stays so until told.
            libc::PTRACE_EVENT_STOP if matches!(signal, libc::SIGSTOP | libc::SIGTSTP | libc::SIGTTIN | libc::SIGTTOU) => go(libc::PTRACE_LISTEN as _, 0),
            _ => go(libc::PTRACE_CONT as _, 0),
        }
    }

    /// The error a followed process gets for the call it is about to make.
    unsafe fn refusal(rules: &Rules, pid: i32) -> Option<(i32, Option<SocketAddr>)> {
        /// `ptrace_syscall_info` as it is for a filter's stop.
        #[repr(C)]
        #[derive(Default)]
        struct Info {
            op: u8,
            pad: [u8; 3],
            arch: u32,
            ip: u64,
            sp: u64,
            nr: u64,
            args: [u64; 6],
            data: u64,
        }
        const GET_SYSCALL_INFO: libc::c_uint = 0x420e;
        let mut info = Info::default();
        let got = libc::ptrace(GET_SYSCALL_INFO as _, pid, std::mem::size_of::<Info>(), &mut info as *mut Info);
        if got <= 0 || info.op != 3 {
            return Some((libc::EACCES, None));
        }
        let udp = info.nr == libc::SYS_sendto as u64;
        let (at, len) = if udp { (info.args[4], info.args[5]) } else { (info.args[1], info.args[2]) };
        refused(rules, pid as u32, at, len, udp)
    }

    /// The error for a connection that may not be made, and where it went.
    fn refused(rules: &Rules, pid: u32, at: u64, len: u64, udp: bool) -> Option<(i32, Option<SocketAddr>)> {
        match place(pid, at, len) {
            Ok(Place::Net(ip, port)) => rules.refuses(ip, port, udp).map(|error| (error, Some(SocketAddr::new(ip, port)))),
            Ok(Place::Socket(name)) => {
                let real = std::path::Path::new(&format!("/proc/{pid}/cwd")).join(&name).canonicalize().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                (rules.closed && !rules.own_socket(&name, &real)).then_some((libc::EACCES, None))
            }
            // The host of a virtual machine, among others. What a program
            // asks its own kernel about the network goes on.
            Ok(Place::Other(family)) => (rules.closed && ![libc::AF_UNSPEC, libc::AF_NETLINK].contains(&family)).then_some((libc::EACCES, None)),
            // What cannot be read cannot be let through.
            Err(_) => Some((libc::EACCES, None)),
        }
    }

    /// The call is not made and ends with `error`.
    #[cfg(target_arch = "x86_64")]
    unsafe fn turn_away(pid: i32, error: i32) -> bool {
        // `orig_rax` and `rax` in `user_regs_struct`.
        libc::ptrace(libc::PTRACE_POKEUSER, pid, 15 * 8 as libc::c_long, -1 as libc::c_long) == 0 && libc::ptrace(libc::PTRACE_POKEUSER, pid, 10 * 8 as libc::c_long, -(error as libc::c_long)) == 0
    }

    #[cfg(target_arch = "aarch64")]
    unsafe fn turn_away(pid: i32, error: i32) -> bool {
        const PRSTATUS: libc::c_long = 1;
        const SYSTEM_CALL: libc::c_long = 0x404;
        let mut regs = [0u64; 34];
        let mut all = libc::iovec { iov_base: regs.as_mut_ptr().cast(), iov_len: std::mem::size_of_val(&regs) };
        if libc::ptrace(libc::PTRACE_GETREGSET, pid, PRSTATUS, &mut all as *mut libc::iovec) != 0 {
            return false;
        }
        *all.iov_base.cast::<u64>() = i64::from(-error) as u64;
        let mut none = -1i32;
        let mut call = libc::iovec { iov_base: (&mut none as *mut i32).cast(), iov_len: 4 };
        libc::ptrace(libc::PTRACE_SETREGSET, pid, PRSTATUS, &mut all as *mut libc::iovec) == 0 && libc::ptrace(libc::PTRACE_SETREGSET, pid, SYSTEM_CALL, &mut call as *mut libc::iovec) == 0
    }

    enum Place {
        Net(IpAddr, u16),
        Socket(String),
        Other(i32),
    }

    /// Where a process is about to connect to.
    fn place(pid: u32, at: u64, len: u64) -> std::io::Result<Place> {
        use std::os::unix::fs::FileExt;
        let mut raw = [0u8; 110];
        let len = (len as usize).min(raw.len());
        std::fs::File::open(format!("/proc/{pid}/mem"))?.read_exact_at(&mut raw[..len], at)?;
        let port = u16::from_be_bytes([raw[2], raw[3]]);
        Ok(match i32::from(u16::from_ne_bytes([raw[0], raw[1]])) {
            libc::AF_INET if len >= 8 => Place::Net(IpAddr::from([raw[4], raw[5], raw[6], raw[7]]), port),
            libc::AF_INET6 if len >= 24 => Place::Net(<[u8; 16]>::try_from(&raw[8..24]).map(IpAddr::from).map_err(std::io::Error::other)?, port),
            // Too short to lead anywhere.
            libc::AF_INET | libc::AF_INET6 => Place::Other(libc::AF_UNSPEC),
            libc::AF_UNIX => {
                let name = &raw[2..len.max(2)];
                Place::Socket(match name.first() {
                    Some(0) => String::from_utf8_lossy(name).replace('\0', "@"),
                    _ => String::from_utf8_lossy(name.split(|b| *b == 0).next().unwrap_or(&[])).into_owned(),
                })
            }
            family => Place::Other(family),
        })
    }
}
