use crate::win::{wide, Handle};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{FileExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, LocalFree, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetAce, GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, INHERITED_ACE, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetFileInformationByHandle, LockFileEx, BY_HANDLE_FILE_INFORMATION, FILE_APPEND_DATA, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_WRITE_DATA,
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, WRITE_DAC, WRITE_OWNER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::IO::OVERLAPPED;

const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// "Whoever made it" and "whoever owns it": this user, for files of theirs.
const CREATOR: &str = "S-1-3-0";
const OWNER_RIGHTS: &str = "S-1-3-4";

/// The security id of the user a process token belongs to.
pub(crate) fn token_user(token: &Handle) -> Option<String> {
    let mut len = 0u32;
    // SAFETY: asks for the size, then fills an aligned buffer of that size.
    unsafe {
        GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if len == 0 || GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) == 0 {
            return None;
        }
        sid_text((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

/// This user's security id, as text.
pub fn user_sid() -> Option<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(|| {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo handle of this process needs no closing.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        token_user(&Handle::new(token)?)
    })
    .as_deref()
}

/// # Safety
/// `sid` points to a valid security id.
unsafe fn sid_text(sid: PSID) -> Option<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    if ConvertSidToStringSidW(sid, &mut text) == 0 {
        return None;
    }
    let len = (0..).take_while(|i| *text.add(*i) != 0).count();
    let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
    LocalFree(text.cast());
    Some(out)
}

/// A security descriptor the system allocated.
pub(crate) struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    /// Full access for this user, the system and administrators, nobody else.
    pub(crate) fn private(inherit: bool) -> io::Result<Self> {
        let me = user_sid().ok_or_else(|| io::Error::other("this user has no security id"))?;
        let flags = if inherit { "OICI" } else { "" };
        let text = wide(format!("D:P(A;{flags};GA;;;SY)(A;{flags};GA;;;BA)(A;{flags};GA;;;{me})"));
        let mut out: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL-terminated string; the result is freed on drop.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut out, std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(out))
    }

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0, bInheritHandle: 0 }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the system with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

/// One entry of an access list.
struct Entry {
    sid: String,
    allows: bool,
    mask: u32,
    inherited: bool,
}

/// Who owns `path`, and who its access list names. `None` for the list means
/// it has none, which gives everyone everything.
fn access(path: &Path) -> io::Result<(String, Option<Vec<Entry>>)> {
    let name = wide(path);
    let mut owner: PSID = std::ptr::null_mut();
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated name and valid places for the answers, which
    // point into the descriptor freed below.
    unsafe {
        let rc = GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut acl,
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        let descriptor = Descriptor(descriptor);
        let owner = sid_text(owner).unwrap_or_default();
        if acl.is_null() {
            return Ok((owner, None));
        }
        let mut entries = Vec::new();
        for n in 0..(*acl).AceCount as u32 {
            let mut ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(acl, n, &mut ace) == 0 {
                return Err(io::Error::last_os_error());
            }
            let header = *ace.cast::<ACE_HEADER>();
            // 0 allows and 1 denies, both laid out alike; other kinds
            // (conditions, objects) count as someone else's.
            let sid = if header.AceType <= 1 {
                let sid = std::ptr::addr_of!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart) as PSID;
                sid_text(sid).unwrap_or_default()
            } else {
                String::new()
            };
            entries.push(Entry { sid, allows: header.AceType != 1, mask: (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask, inherited: header.AceFlags as u32 & INHERITED_ACE != 0 });
        }
        drop(descriptor);
        Ok((owner, Some(entries)))
    }
}

fn is_mine(sid: &str) -> bool {
    [SYSTEM, ADMINISTRATORS, CREATOR, OWNER_RIGHTS].contains(&sid) || Some(sid) == user_sid()
}

/// Only this user (and the system and administrators, who can reach any
/// file) has access.
fn only_mine(path: &Path) -> io::Result<bool> {
    Ok(access(path)?.1.is_some_and(|entries| entries.iter().all(|e| !e.allows || is_mine(&e.sid))))
}

/// A file these options create is this user's alone: the caller also passes
/// it to [`super::make_private`], since Windows takes a new file's access
/// from its folder.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// `mkdir` for a directory only this user can enter, private from the start.
pub fn mkdir_private(dir: &Path) -> io::Result<()> {
    let descriptor = Descriptor::private(true)?;
    let name = wide(dir);
    // SAFETY: a NUL-terminated name and attributes that outlive the call.
    if unsafe { windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(name.as_ptr(), &descriptor.attributes()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn try_make_private(path: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    // Under the user's profile, where Meccha keeps its files, this holds
    // already and nothing is changed.
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || only_mine(path)? {
        return Ok(());
    }
    let descriptor = Descriptor::private(meta.is_dir())?;
    let name = wide(path);
    let (mut present, mut defaulted) = (0, 0);
    let mut acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: the list points into the descriptor, which outlives the calls.
    unsafe {
        if GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted) == 0 {
            return Err(io::Error::last_os_error());
        }
        let what = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        match SetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, what, std::ptr::null_mut(), std::ptr::null_mut(), acl, std::ptr::null_mut()) {
            ERROR_SUCCESS => Ok(()),
            rc => Err(io::Error::from_raw_os_error(rc as i32)),
        }
    }
}

/// A real directory (never a link or junction) of this user's, closed to
/// others when they had access.
pub fn is_private_dir(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return false };
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return false;
    }
    // An elevated program's files belong to the administrators.
    if !access(dir).is_ok_and(|(owner, _)| owner == ADMINISTRATORS || Some(owner.as_str()) == user_sid()) {
        return false;
    }
    try_make_private(dir).is_ok()
}

/// This user owns `dir`, and nobody else can write in it.
pub fn owned_by_user(dir: &Path) -> bool {
    const WRITES: u32 = FILE_WRITE_DATA | FILE_APPEND_DATA | WRITE_DAC | WRITE_OWNER | 0x4000_0000 | 0x1000_0000;
    let Ok((owner, Some(entries))) = access(dir) else { return false };
    (owner == ADMINISTRATORS || Some(owner.as_str()) == user_sid()) && entries.iter().all(|e| !e.allows || e.mask & WRITES == 0 || is_mine(&e.sid))
}

/// Replacing the file by a rename would lose something: it has other hard
/// links, or access rights given to it alone.
pub fn write_in_place(path: &Path) -> bool {
    let linked = File::open(path).is_ok_and(|file| {
        // SAFETY: plain data the call fills.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0 && info.nNumberOfLinks > 1 }
    });
    linked || access(path).is_ok_and(|(_, entries)| entries.is_some_and(|e| e.iter().any(|e| !e.inherited)))
}

/// What a file that is not regular is, in words.
pub fn special_kind(meta: &std::fs::Metadata) -> &'static str {
    if meta.file_attributes() & FILE_ATTRIBUTE_DEVICE != 0 {
        "a device"
    } else {
        "not a regular file"
    }
}

/// Windows runs a program by its name's ending; there is nothing to set.
pub fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Permission bits: Windows has none.
pub fn mode(_path: &Path) -> Option<u32> {
    None
}

/// See [`set_mode`], which does the work here.
pub fn with_mode(options: &mut OpenOptions, _mode: u32) -> &mut OpenOptions {
    // Its access list may have to be changed while it is open.
    options.share_mode(7)
}

/// A mode that shuts others out makes the file private; others mean nothing.
pub fn set_mode(_file: &File, path: &Path, mode: u32) -> io::Result<()> {
    if mode & 0o077 == 0 {
        try_make_private(path)?;
    }
    Ok(())
}

/// Put `from` in the place of `to`, in one step. A virus scanner or another
/// program that has the file open for a moment is waited for.
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut wait = Duration::from_millis(5);
    loop {
        match std::fs::rename(from, to) {
            // Access denied, sharing violation.
            Err(err) if matches!(err.raw_os_error(), Some(5 | 32)) && wait < Duration::from_millis(400) && !to.is_dir() && !read_only(to) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            done => return done,
        }
    }
}

fn read_only(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly())
}

/// Read at `offset`. (This moves the file's own position; callers that care
/// open it for this alone.)
pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    file.seek_read(buf, offset)
}

fn lock_with(file: &File, flags: u32) -> io::Result<()> {
    // A Windows lock keeps others from the bytes it covers. One byte far
    // past any content keeps it a lock between those who ask for it.
    // SAFETY: plain data, and a handle that is open for the call.
    let mut at: OVERLAPPED = unsafe { std::mem::zeroed() };
    at.Anonymous.Anonymous.Offset = u32::MAX - 1;
    at.Anonymous.Anonymous.OffsetHigh = i32::MAX as u32;
    if unsafe { LockFileEx(file.as_raw_handle(), flags, 0, 1, 0, &mut at) } == 0 {
        return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32));
    }
    Ok(())
}

/// Wait for the exclusive lock on `file`, which is held until it is closed.
/// It binds only those who ask for it: anyone can read and write the file.
pub fn lock(file: &File) -> io::Result<()> {
    lock_with(file, LOCKFILE_EXCLUSIVE_LOCK)
}

/// [`lock`] without waiting: an error when someone else holds it.
pub fn try_lock(file: &File) -> io::Result<()> {
    lock_with(file, LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY)
}

/// Like [`try_lock`], for a lock that any number may have together, as long as
/// nobody has it alone.
pub fn try_share(file: &File) -> io::Result<()> {
    lock_with(file, LOCKFILE_FAIL_IMMEDIATELY)
}

/// Bytes this user can still write on the disk that holds `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let dir = if path.is_dir() { path } else { path.parent()? };
    let name = wide(dir);
    let mut free = 0u64;
    // SAFETY: a NUL-terminated name and a place for the answer.
    (unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
}

/// The error of a full disk.
pub const DISK_FULL: i32 = windows_sys::Win32::Foundation::ERROR_DISK_FULL as i32;

/// A symbolic link. Windows allows them to administrators and in developer
/// mode; elsewhere this fails with the system's reason.
pub fn symlink(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    let whole = if target.is_absolute() { target.to_path_buf() } else { link.parent().unwrap_or(Path::new("")).join(target) };
    if whole.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Remove a folder and what is in it. Files of a program that has just been
/// stopped stay locked for a moment: this waits for them.
pub fn remove_dir_all(path: &Path) -> io::Result<()> {
    let mut wait = Duration::from_millis(10);
    loop {
        match std::fs::remove_dir_all(path) {
            // Access denied, sharing violation, not empty (still going).
            Err(err) if matches!(err.raw_os_error(), Some(5 | 32 | 145)) && wait < Duration::from_secs(1) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            done => return done,
        }
    }
}

/// The file is there; whether Windows runs it is up to its name.
pub fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The version a program's file carries (`161.0.6998.35`), without running it.
pub fn program_version(path: &Path) -> Option<[u16; 4]> {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO};
    let name = wide(path);
    // SAFETY: a NUL-terminated name, a buffer of the size asked for, and a
    // pointer into that buffer read only when the system vouches for it.
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut());
        let mut data = vec![0u64; (size as usize).div_ceil(8)];
        if size == 0 || GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return None;
        }
        let mut info: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut len = 0;
        if VerQueryValueW(data.as_ptr().cast(), wide("\\").as_ptr(), &mut info, &mut len) == 0 || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let info = info.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Some([(info.dwFileVersionMS >> 16) as u16, info.dwFileVersionMS as u16, (info.dwFileVersionLS >> 16) as u16, info.dwFileVersionLS as u16])
    }
}

/// Another program has the file open and shares it with nobody.
pub fn held_by_another(path: &Path) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    File::open(path).is_err_and(|err| err.raw_os_error() == Some(SHARING_VIOLATION))
}

/// Nobody but this user (and the system) can read it.
pub fn is_private(path: &Path) -> bool {
    only_mine(path).unwrap_or(false)
}

/// The file `path` names (a link itself, not what it leads to), and how
/// many names it has.
pub fn identity(path: &Path) -> Option<(super::Identity, u64)> {
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Asks for no access: a file someone else has open can be told too.
    let file = OpenOptions::new().access_mode(0).custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT).open(path).ok()?;
    // SAFETY: an open file and a structure to fill.
    let info = unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        (GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0).then_some(info)
    }?;
    let file = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Some((super::Identity { device: info.dwVolumeSerialNumber.into(), file }, info.nNumberOfLinks.into()))
}
