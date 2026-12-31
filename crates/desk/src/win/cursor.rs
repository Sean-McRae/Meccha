//! Meccha's own pointer on the screen: a small window that lets every click
//! through, never has the keyboard, is in no picture, and lies right over the
//! window worked in, so that whatever covers that covers it too.

use super::*;
use crate::sprite;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use windows::Win32::Foundation::{COLORREF, LRESULT, SIZE};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, AC_SRC_ALPHA, BLENDFUNCTION, MONITOR_DEFAULTTONEAREST};

pub(super) struct Cursor(Sender<Option<(i32, i32, u64)>>, Arc<AtomicU32>);

const GLIDE: Duration = Duration::from_millis(220);

impl Cursor {
    pub(super) fn start() -> Cursor {
        let (tx, rx) = channel();
        let id = Arc::new(AtomicU32::new(0));
        let told = id.clone();
        let _ = std::thread::Builder::new().name("desk-pointer".into()).spawn(move || {
            told.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
            draw(rx)
        });
        Cursor(tx, id)
    }

    pub(super) fn go(&self, at: Option<(i32, i32)>, window: u64) {
        let _ = self.0.send(at.map(|(x, y)| (x, y, window)));
        // It waits for messages, so that whoever asks its window something is
        // answered at once.
        let _ = unsafe { PostThreadMessageW(self.1.load(Ordering::Relaxed), WM_NULL, WPARAM(0), LPARAM(0)) };
    }
}

unsafe extern "system" fn proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(w, msg, wp, lp) }
}

fn scale_at(x: i32, y: i32) -> f64 {
    let (mut dx, mut dy) = (96, 96);
    let _ = unsafe { GetDpiForMonitor(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    dx as f64 / 96.0
}

/// The person has turned animations off.
fn calm() -> bool {
    let mut on = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut c_void), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    !on.as_bool()
}

fn draw(rx: Receiver<Option<(i32, i32, u64)>>) {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let name = windows::core::w!("MecchaPointer");
        let class = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: name, ..Default::default() };
        RegisterClassW(&class);
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let Ok(w) = CreateWindowExW(style, name, name, WS_POPUP, 0, 0, 1, 1, None, None, None, None) else { return };
        if !sprite::filmed() {
            let _ = SetWindowDisplayAffinity(w, WDA_EXCLUDEFROMCAPTURE);
        }
        // It at the scale of the screen it is on, and how much of the fox is
        // shown.
        let mut drawn: Option<(f64, sprite::Sprite)> = None;
        let mut fox = 0.0;
        // Since when it is still.
        let mut rest = Instant::now();
        // Where it is, where it began, where it goes and since when.
        let mut at: Option<(f64, f64)> = None;
        let mut way: Option<((f64, f64), (f64, f64), Instant, u64)> = None;
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            match rx.try_recv() {
                Err(TryRecvError::Disconnected) => {
                    let _ = DestroyWindow(w);
                    return;
                }
                Err(TryRecvError::Empty) => {
                    MsgWaitForMultipleObjects(None, false, if way.is_some() { 12 } else if at.is_some() && fox > 0.0 { 25 } else { 200 }, QS_ALLINPUT);
                }
                Ok(None) => {
                    (at, way) = (None, None);
                    let _ = ShowWindow(w, SW_HIDE);
                }
                Ok(Some((x, y, over))) => {
                    let to = (x as f64, y as f64);
                    let scale = scale_at(x, y) * sprite::larger();
                    if drawn.as_ref().is_none_or(|d| d.0 != scale) {
                        drawn = Some((scale, sprite::Sprite::new(scale)));
                        fox = 0.0;
                    }
                    let began = if calm() { Instant::now().checked_sub(GLIDE).unwrap_or_else(Instant::now) } else { Instant::now() };
                    if at != Some(to) {
                        rest = began + GLIDE;
                    }
                    way = Some((at.unwrap_or(to), to, began, over));
                }
            }
            let Some((scale, sprite)) = &drawn else { continue };
            let much = sprite::fox(rest.elapsed(), calm());
            if at.is_some() && much != fox || way.is_some() && fox == 0.0 {
                paint(w, sprite.size, &sprite.with(much));
                fox = much;
            }
            if let Some((from, to, began, over)) = way {
                let t = (began.elapsed().as_secs_f64() / GLIDE.as_secs_f64()).min(1.0);
                // Quick at first, then slowly to a stop.
                let k = 1.0 - (1.0 - t).powi(3);
                let now = (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k);
                at = Some(now);
                let tip = sprite::TIP * scale;
                // Right over the window worked in, under whatever covers it.
                let above = GetWindow(hwnd(over), GW_HWNDPREV).ok().filter(|p| *p != w);
                let order = if GetWindow(hwnd(over), GW_HWNDPREV).is_ok_and(|p| p == w) { SWP_NOZORDER } else { SET_WINDOW_POS_FLAGS(0) };
                let _ = SetWindowPos(w, Some(above.unwrap_or(HWND_TOP)), (now.0 - tip).round() as i32, (now.1 - tip).round() as i32, sprite.size as i32, sprite.size as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW | order);
                if t >= 1.0 {
                    way = None;
                }
            }
        }
    }
}

fn paint(w: HWND, size: usize, bits: &[u8]) {
    unsafe {
        let screen = GetDC(None);
        if let Ok(c) = Canvas::new(screen, size as i32, size as i32) {
            std::ptr::copy_nonoverlapping(bits.as_ptr(), c.bits as *mut u8, bits.len());
            let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let extent = SIZE { cx: size as i32, cy: size as i32 };
            let _ = UpdateLayeredWindow(w, Some(screen), None, Some(&extent), Some(c.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
        ReleaseDC(None, screen);
    }
}
