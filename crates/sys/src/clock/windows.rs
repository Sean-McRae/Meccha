use std::time::Duration;
use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes};

/// Time since the machine started, sleep included.
pub fn since_boot() -> Option<Duration> {
    // SAFETY: takes nothing and cannot fail.
    Some(Duration::from_millis(unsafe { GetTickCount64() }))
}

/// The system's own steady clock.
pub fn monotonic() -> Option<Duration> {
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut count, mut per_second) = (0i64, 0i64);
    // SAFETY: places for the answers.
    unsafe { QueryPerformanceCounter(&mut count) != 0 && QueryPerformanceFrequency(&mut per_second) != 0 && per_second > 0 }
        .then(|| Duration::from_nanos((count as u128 * 1_000_000_000 / per_second as u128) as u64))
}

/// A name for this start of the machine, different after the next. (A shut
/// down that Windows resumes from is the same start, and its clock runs on.)
pub fn boot_id() -> Option<String> {
    crate::win::registry_number(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters", "BootId").map(|id| format!("boot-{id}"))
}

type Times = unsafe extern "system" fn(HANDLE, *mut FILETIME, *mut FILETIME, *mut FILETIME, *mut FILETIME) -> windows_sys::core::BOOL;

fn cpu(times: Times, of: HANDLE) -> Option<Duration> {
    let mut at = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    let [created, exited, kernel, user] = &mut at;
    // SAFETY: the pseudo handle of this thread or process, and four places.
    if unsafe { times(of, created, exited, kernel, user) } == 0 {
        return None;
    }
    let steps = |t: &FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
    Some(Duration::from_nanos((steps(kernel) + steps(user)) * 100))
}

/// Processor time this thread has used.
pub fn thread_cpu() -> Option<Duration> {
    cpu(GetThreadTimes, unsafe { GetCurrentThread() })
}

/// Processor time this process has used.
pub fn process_cpu() -> Option<Duration> {
    cpu(GetProcessTimes, unsafe { GetCurrentProcess() })
}

/// Processor time another process has used.
pub fn cpu_of(pid: i32) -> Option<Duration> {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid <= 0 {
        return None;
    }
    // SAFETY: opens by number; the handle is closed on drop.
    let process = crate::win::Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32) })?;
    cpu(GetProcessTimes, process.0)
}
