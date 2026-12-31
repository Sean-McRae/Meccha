//! When the person last did something with mouse or keyboard themselves: what
//! Meccha sends carries its mark, and all the rest is theirs, also what comes
//! from afar or from a touchpad. Only that it was, and when, is kept; which
//! key it was only while Meccha holds the same one, so as not to take it out
//! of their hand. Nobody asks any more: it no longer listens.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, OnceLock};
use windows::Win32::UI::Input::{GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEKEYBOARD};

/// Keys that Meccha holds, and whether the person does too.
pub(super) static BOTH: LazyLock<crate::keys::Both> = LazyLock::new(Default::default);
static LISTENS: AtomicBool = AtomicBool::new(false);
/// When it was asked for and when they did something last; 0: never.
static ASKED: AtomicU64 = AtomicU64::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);

/// Milliseconds, from 1 on.
fn now() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    BASE.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// For how many milliseconds they have done nothing, once they have done
/// something since it listens.
pub(super) fn theirs() -> Option<u64> {
    ASKED.store(now(), Ordering::Relaxed);
    if !LISTENS.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new().name("desk-person".into()).spawn(|| {
            // Where Windows does not allow it, it is not tried again.
            if listen().is_ok() {
                LAST.store(0, Ordering::Relaxed);
                LISTENS.store(false, Ordering::Release);
            }
        });
    }
    Some(LAST.load(Ordering::Relaxed)).filter(|t| *t > 0).map(|t| now().saturating_sub(t))
}

fn listen() -> windows::core::Result<()> {
    let of = |flags: RAWINPUTDEVICE_FLAGS, to: HWND| [2, 6].map(|usage| RAWINPUTDEVICE { usUsagePage: 1, usUsage: usage, dwFlags: flags, hwndTarget: to });
    let size = std::mem::size_of::<RAWINPUTDEVICE>() as u32;
    // SAFETY: the window belongs to this thread and is gone before it ends.
    unsafe {
        let w = CreateWindowExW(WINDOW_EX_STYLE(0), windows::core::w!("STATIC"), PCWSTR::null(), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)?;
        if let Err(e) = RegisterRawInputDevices(&of(RIDEV_INPUTSINK, w), size) {
            let _ = DestroyWindow(w);
            return Err(e);
        }
        SetTimer(Some(w), 1, 10_000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_INPUT {
                came(HRAWINPUT(msg.lParam.0 as *mut c_void));
            }
            if msg.message == WM_TIMER && now().saturating_sub(ASKED.load(Ordering::Relaxed)) > 60_000 {
                break;
            }
            DispatchMessageW(&msg);
        }
        let _ = RegisterRawInputDevices(&of(RIDEV_REMOVE, HWND::default()), size);
        let _ = DestroyWindow(w);
    }
    Ok(())
}

/// Something was done, by the person unless it carries Meccha's mark. What
/// cannot be told is theirs.
fn came(input: HRAWINPUT) {
    let mut raw = RAWINPUT::default();
    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
    // SAFETY: `raw` has room for one event of a mouse or a keyboard, and its
    // kind says which of the two it is.
    unsafe {
        let got = GetRawInputData(input, RID_INPUT, Some(&mut raw as *mut _ as *mut c_void), &mut size, std::mem::size_of::<RAWINPUTHEADER>() as u32);
        let known = got != 0 && got != u32::MAX;
        if !known || raw.header.dwType != RIM_TYPEKEYBOARD.0 {
            if !known || raw.data.mouse.ulExtraInformation != MARK as u32 {
                LAST.store(now(), Ordering::Relaxed);
            }
            return;
        }
        let k = raw.data.keyboard;
        if k.ExtraInformation == MARK as u32 {
            return;
        }
        LAST.store(now(), Ordering::Relaxed);
        // Bit 0: it comes up; bit 1: the one on the right, but for Shift.
        let right = k.Flags & 2 != 0;
        let code = match k.VKey {
            0x10 => 0xa0 + (k.MakeCode == 0x36) as u16,
            0x11 => 0xa2 + right as u16,
            0x12 => 0xa4 + right as u16,
            code => code,
        };
        if code < 0xff {
            BOTH.came(code as u8, k.Flags & 1 == 0);
        }
    }
}
