use super::Memory;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

pub fn memory() -> Option<Memory> {
    // SAFETY: plain data with its size set, which the call fills.
    unsafe {
        let mut status: MEMORYSTATUSEX = std::mem::zeroed();
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0).then_some(Memory { total: status.ullTotalPhys, free: status.ullAvailPhys })
    }
}
