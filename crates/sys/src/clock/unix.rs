use std::time::Duration;

fn read(clock: libc::clockid_t) -> Option<Duration> {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes into the timespec we own.
    (unsafe { libc::clock_gettime(clock, &mut ts) } == 0).then(|| Duration::new(ts.tv_sec.max(0) as u64, ts.tv_nsec.max(0) as u32))
}

/// Time since the machine started, sleep included.
pub fn since_boot() -> Option<Duration> {
    // Linux's CLOCK_MONOTONIC stops during suspend, macOS's does not.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    read(CLOCK)
}

/// The system's own steady clock (CLOCK_MONOTONIC).
pub fn monotonic() -> Option<Duration> {
    read(libc::CLOCK_MONOTONIC)
}

/// A name for this start of the machine, different after the next.
#[cfg(target_os = "macos")]
pub fn boot_id() -> Option<String> {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: the name is NUL-terminated, and sysctlbyname writes at most
    // `len` bytes into the buffer we own.
    let rc = unsafe { libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 {
        return None;
    }
    let text = buf[..len.min(buf.len())].split(|b| *b == 0).next()?;
    Some(String::from_utf8_lossy(text).trim().to_string())
}

/// A name for this start of the machine, different after the next.
#[cfg(not(target_os = "macos"))]
pub fn boot_id() -> Option<String> {
    Some(std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?.trim().to_string())
}

/// Processor time this thread has used.
pub fn thread_cpu() -> Option<Duration> {
    read(libc::CLOCK_THREAD_CPUTIME_ID)
}

/// Processor time this process has used.
pub fn process_cpu() -> Option<Duration> {
    // SAFETY: getrusage fills the struct we own.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return None;
    }
    let time = |tv: libc::timeval| Duration::from_secs_f64((tv.tv_sec as f64 + tv.tv_usec as f64 / 1e6).max(0.0));
    Some(time(usage.ru_utime) + time(usage.ru_stime))
}

/// Processor time another process has used; from Linux's `/proc`, other
/// systems say nothing.
pub fn cpu_of(pid: i32) -> Option<Duration> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name before the bracket may hold blanks.
    let mut after = text.rsplit_once(')')?.1.split_whitespace().skip(11);
    let ticks = after.next()?.parse::<u64>().ok()? + after.next()?.parse::<u64>().ok()?;
    // SAFETY: takes and returns plain numbers.
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    Some(Duration::from_millis(ticks * 1_000 / per_second))
}
