//! A small window to try the desktop's hands on: Windows' own controls, and a
//! line that says what was last done to them.

#[cfg(not(windows))]
fn main() {
    eprintln!("this window is for Windows; tests/window.py and tests/window.swift are its twins");
}

#[cfg(windows)]
fn main() {
    app::main();
}

#[cfg(windows)]
mod app {
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetDC, GetStockObject, LineTo, MoveToEx, ReleaseDC, COLOR_BTNFACE, COLOR_WINDOW, DEFAULT_GUI_FONT, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use std::sync::Mutex;

    const NAME: i32 = 10;
    const LOUD: i32 = 11;
    const GREET: i32 = 12;
    const FRUITS: i32 = 13;
    const COLOR: i32 = 14;
    const ASK: i32 = 15;
    const SECRET: i32 = 16;
    const SAID: i32 = 17;
    const NOTES: i32 = 18;
    const WIPE: i32 = 19;

    /// Where a line is being drawn from, and where to.
    static LINE: Mutex<Option<[i32; 4]>> = Mutex::new(None);

    /// A place that draws what the mouse does and is no control to anybody.
    unsafe extern "system" fn board(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
        let mut line = LINE.lock().unwrap();
        match msg {
            WM_LBUTTONDOWN => {
                *line = Some([x, y, x, y]);
                unsafe { SetCapture(w) };
            }
            WM_MOUSEMOVE => {
                if let Some(l) = line.as_mut() {
                    unsafe {
                        let dc = GetDC(Some(w));
                        let _ = MoveToEx(dc, l[2], l[3], None);
                        let _ = LineTo(dc, x, y);
                        ReleaseDC(Some(w), dc);
                    }
                    (l[2], l[3]) = (x, y);
                }
            }
            WM_LBUTTONUP => {
                let done = line.take();
                drop(line);
                let _ = unsafe { ReleaseCapture() };
                if let (Some(l), Ok(top)) = (done, unsafe { GetParent(w) }) {
                    say(top, &format!("Drew {} across and {} down", x - l[0], y - l[1]));
                }
            }
            _ => {
                drop(line);
                return unsafe { DefWindowProcW(w, msg, wp, lp) };
            }
        }
        LRESULT(0)
    }

    fn item(w: HWND, id: i32) -> HWND {
        unsafe { GetDlgItem(Some(w), id) }.unwrap_or_default()
    }

    fn text(w: HWND, id: i32) -> String {
        let mut buf = [0u16; 512];
        let n = unsafe { GetWindowTextW(item(w, id), &mut buf) };
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn say(w: HWND, s: &str) {
        let _ = unsafe { SetWindowTextW(item(w, SAID), &HSTRING::from(s)) };
    }

    const LOCK: u32 = WM_APP + 7;

    unsafe extern "system" fn proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let (id, what) = ((wp.0 & 0xffff) as i32, (wp.0 >> 16) as u32);
                match (id, what) {
                    (GREET, 0 | 1) => say(w, &format!("Hello {}", text(w, NAME))),
                    (WIPE, 0) => say(w, "Wiped"),
                    (LOUD, 0) => {
                        let on = unsafe { SendMessageW(item(w, LOUD), BM_GETCHECK, None, None) }.0 == 1;
                        say(w, if on { "Loud on" } else { "Loud off" });
                    }
                    (FRUITS, LBN_SELCHANGE) => {
                        let at = unsafe { SendMessageW(item(w, FRUITS), LB_GETCURSEL, None, None) };
                        let mut buf = [0u16; 256];
                        let n = unsafe { SendMessageW(item(w, FRUITS), LB_GETTEXT, Some(WPARAM(at.0 as usize)), Some(LPARAM(buf.as_mut_ptr() as isize))) };
                        say(w, &format!("Took {}", String::from_utf16_lossy(&buf[..n.0.max(0) as usize])));
                    }
                    (COLOR, CBN_SELCHANGE) => {
                        let at = unsafe { SendMessageW(item(w, COLOR), CB_GETCURSEL, None, None) };
                        say(w, &format!("Color {}", ["Red", "Green", "Blue"].get(at.0 as usize).unwrap_or(&"none")));
                    }
                    (ASK, 0) => {
                        let yes = unsafe { MessageBoxW(Some(w), w!("Go on with it?"), w!("Question"), MB_YESNO) };
                        say(w, if yes == IDYES { "Said yes" } else { "Said no" });
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            // Windows then refuses all others who want a window in front.
            // Only the program in front may ask for that.
            LOCK => LRESULT(unsafe { LockSetForegroundWindow(LSFW_LOCK) }.is_ok() as isize),
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(w, msg, wp, lp) },
        }
    }

    pub fn main() {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let me: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: me, lpszClassName: w!("DeskTest"), hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut _), hCursor: LoadCursorW(None, IDC_ARROW).unwrap(), ..Default::default() };
            RegisterClassW(&class);
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(board), lpszClassName: w!("DeskBoard"), hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _), ..class });
            // The person's twin has a name and a place of its own.
            let title = HSTRING::from(std::env::args().nth(1).unwrap_or_else(|| "Desk test".into()));
            let at = |n: usize, or: i32| std::env::args().nth(n).and_then(|a| a.parse().ok()).unwrap_or(or);
            let (menu, tools) = (CreateMenu().unwrap(), CreatePopupMenu().unwrap());
            let _ = AppendMenuW(tools, MF_STRING, WIPE as usize, w!("Wipe board"));
            let _ = AppendMenuW(menu, MF_POPUP, tools.0 as usize, w!("Tools"));
            let win = CreateWindowExW(WINDOW_EX_STYLE(0), w!("DeskTest"), &title, WS_OVERLAPPEDWINDOW, at(2, 120), at(3, 90), 640, 560, None, Some(menu), Some(me), None).unwrap();
            let font = GetStockObject(DEFAULT_GUI_FONT);
            let make = |class: PCWSTR, text: PCWSTR, style: u32, at: [i32; 4], id: i32| {
                let c = CreateWindowExW(WINDOW_EX_STYLE(0), class, text, WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), at[0], at[1], at[2], at[3], Some(win), Some(HMENU(id as isize as *mut _)), Some(me), None).unwrap();
                SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                c
            };
            let (tab, border) = (WS_TABSTOP.0, WS_BORDER.0);
            make(w!("STATIC"), w!("Name:"), 0, [20, 24, 80, 20], 0);
            make(w!("EDIT"), w!(""), tab | border | ES_AUTOHSCROLL as u32, [110, 20, 240, 24], NAME);
            make(w!("BUTTON"), w!("Greet"), tab, [370, 18, 100, 28], GREET);
            make(w!("BUTTON"), w!("Loud"), tab | BS_AUTOCHECKBOX as u32, [20, 60, 120, 24], LOUD);
            make(w!("BUTTON"), w!("Ask me"), tab, [370, 60, 100, 28], ASK);
            make(w!("STATIC"), w!("Color:"), 0, [20, 104, 80, 20], 0);
            let color = make(w!("COMBOBOX"), w!(""), tab | CBS_DROPDOWNLIST as u32, [110, 100, 160, 200], COLOR);
            for c in ["Red", "Green", "Blue"] {
                let c = HSTRING::from(c);
                SendMessageW(color, CB_ADDSTRING, None, Some(LPARAM(c.as_ptr() as isize)));
            }
            make(w!("STATIC"), w!("Password:"), 0, [20, 144, 80, 20], 0);
            make(w!("EDIT"), w!(""), tab | border | ES_PASSWORD as u32, [110, 140, 160, 24], SECRET);
            make(w!("STATIC"), w!("Fruits"), 0, [20, 180, 80, 20], 0);
            let fruits = make(w!("LISTBOX"), w!(""), tab | border | WS_VSCROLL.0 | LBS_NOTIFY as u32, [20, 204, 200, 120], FRUITS);
            for i in 1..=40 {
                let s = HSTRING::from(match i {
                    1 => "Apple".to_string(),
                    2 => "Banana".to_string(),
                    3 => "Cherry".to_string(),
                    i => format!("Fruit {i}"),
                });
                SendMessageW(fruits, LB_ADDSTRING, None, Some(LPARAM(s.as_ptr() as isize)));
            }
            make(w!("STATIC"), w!("Notes:"), 0, [240, 180, 80, 20], 0);
            make(w!("EDIT"), w!(""), tab | border | (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32, [240, 204, 340, 120], NOTES);
            make(w!("STATIC"), w!("Nothing yet"), 0, [20, 350, 560, 24], SAID);
            make(w!("DeskBoard"), w!(""), border, [240, 380, 340, 100], 20);
            let _ = ShowWindow(win, SW_SHOW);
            // Ctrl+G does what "Greet" does: a key held with another.
            let keys = CreateAcceleratorTableW(&[ACCEL { fVirt: FCONTROL | FVIRTKEY, key: b'G' as u16, cmd: GREET as u16 }]).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if TranslateAcceleratorW(win, keys, &msg) != 0 {
                    continue;
                }
                if !IsDialogMessageW(win, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}
