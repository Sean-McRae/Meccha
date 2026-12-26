//! Small helpers the Windows implementations share.

use std::os::windows::ffi::OsStrExt as _;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};

/// A NUL-terminated wide string.
pub fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

/// A kernel handle, closed when dropped.
pub struct Handle(pub HANDLE);

// SAFETY: a kernel handle is a process-wide number; any thread may use it.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    /// `None` for the null handle functions return when they fail.
    pub fn new(handle: HANDLE) -> Option<Self> {
        (!handle.is_null() && handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE).then_some(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: we own the handle and nobody uses it after this.
        unsafe { CloseHandle(self.0) };
    }
}

/// A string value from the registry.
pub fn registry_string(root: windows_sys::Win32::System::Registry::HKEY, key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
    let (key, name) = (wide(key), wide(name));
    let mut buf = [0u16; 1024];
    let mut len = std::mem::size_of_val(&buf) as u32;
    // SAFETY: NUL-terminated names, and a buffer with its size in bytes.
    let rc = unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    (rc == 0).then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
}

/// A number from the registry.
pub fn registry_number(root: windows_sys::Win32::System::Registry::HKEY, key: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};
    let (key, name) = (wide(key), wide(name));
    let mut value = 0u32;
    let mut len = 4u32;
    // SAFETY: NUL-terminated names, and four bytes for a DWORD.
    let rc = unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut value as *mut u32).cast(), &mut len) };
    (rc == 0).then_some(value)
}

/// Where Git for Windows is installed, by what its installer recorded.
pub fn git_folder() -> Option<std::path::PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| registry_string(root, r"SOFTWARE\GitForWindows", "InstallPath")).map(Into::into)
}
