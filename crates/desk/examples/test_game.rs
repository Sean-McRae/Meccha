//! Two small games for the desktop's hands on Windows: see tests/game.py, its
//! twin.

#[cfg(not(windows))]
fn main() {
    eprintln!("this game is for Windows; tests/game.py and tests/game.swift are its twins");
}

#[cfg(windows)]
fn main() {
    game::main();
}

#[cfg(windows)]
mod game {
    use std::sync::Mutex;
    use std::time::Instant;
    use windows::core::w;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const W: f64 = 480.0;
    const H: f64 = 360.0;
    const TARGETS: usize = 30;
    const THINGS: u32 = 12;

    struct Game {
        aim: bool,
        out: String,
        seed: i64,
        target: (f64, f64),
        since: Instant,
        took: Vec<f64>,
        misses: u32,
        thing: (f64, f64),
        paddle: f64,
        left: bool,
        right: bool,
        caught: u32,
        fell: u32,
        over: bool,
        last: Instant,
    }

    static GAME: Mutex<Option<Game>> = Mutex::new(None);

    impl Game {
        fn some(&mut self, n: f64) -> f64 {
            self.seed = (self.seed * 1_103_515_245 + 12_345) & 0x7fff_ffff;
            ((self.seed >> 8) % n as i64) as f64
        }

        fn end(&mut self, line: String) {
            self.over = true;
            let _ = std::fs::write(&self.out, line);
        }

        fn pressed(&mut self, x: f64, y: f64) {
            if !self.aim || self.over {
                return;
            }
            if (x - self.target.0).abs() <= 12.0 && (y - self.target.1).abs() <= 12.0 {
                self.took.push(self.since.elapsed().as_secs_f64() * 1_000.0);
                self.since = Instant::now();
                self.target = (20.0 + self.some(W - 40.0), 20.0 + self.some(H - 40.0));
                if self.took.len() == TARGETS {
                    let mut all = self.took.clone();
                    all.sort_by(f64::total_cmp);
                    self.end(format!("{} {} {:.1} {:.1}", all.len(), self.misses, all[all.len() / 2], all[all.len() - 1]));
                }
            } else {
                self.misses += 1;
            }
        }

        fn tick(&mut self) {
            let dt = self.last.elapsed().as_secs_f64();
            self.last = Instant::now();
            if self.aim || self.over {
                return;
            }
            self.paddle = (self.paddle + 420.0 * dt * (self.right as i32 - self.left as i32) as f64).clamp(40.0, W - 40.0);
            self.thing.1 += 230.0 * dt;
            if self.thing.1 > H - 24.0 {
                self.caught += u32::from((self.thing.0 - self.paddle).abs() < 50.0);
                self.fell += 1;
                self.thing = (20.0 + self.some(W - 40.0), 0.0);
                if self.fell == THINGS {
                    self.end(format!("{} {} 0 0", self.caught, self.fell - self.caught));
                }
            }
        }

        fn boxes(&self) -> Vec<(f64, f64, f64, f64, u32)> {
            if self.over {
                return vec![(W / 2.0, H / 2.0, W, H, 0xc0_40_20)];
            }
            let mut all = vec![(W / 2.0, H / 2.0, W, H, 0x30_28_20)];
            if self.aim {
                all.push((self.target.0, self.target.1, 24.0, 24.0, 0x30_30_ff));
            } else {
                all.push((self.thing.0, self.thing.1, 20.0, 20.0, 0x30_30_ff));
                all.push((self.paddle, H - 12.0, 80.0, 12.0, 0x50_c8_30));
            }
            all
        }
    }

    unsafe extern "system" fn proc(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let mut lock = GAME.lock().unwrap();
        let Some(g) = lock.as_mut() else {
            drop(lock);
            return unsafe { DefWindowProcW(w, msg, wp, lp) };
        };
        match msg {
            WM_LBUTTONDOWN => {
                g.pressed(lp.0 as i16 as f64, (lp.0 >> 16) as i16 as f64);
                let _ = unsafe { InvalidateRect(Some(w), None, false) };
            }
            WM_KEYDOWN | WM_KEYUP => match wp.0 {
                0x25 => g.left = msg == WM_KEYDOWN,
                0x27 => g.right = msg == WM_KEYDOWN,
                _ => {}
            },
            WM_TIMER => {
                g.tick();
                if !g.aim {
                    let _ = unsafe { InvalidateRect(Some(w), None, false) };
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => unsafe {
                let all = g.boxes();
                // Painting calls this again.
                drop(lock);
                let mut p = PAINTSTRUCT::default();
                let dc = BeginPaint(w, &mut p);
                for (x, y, wide, high, c) in all {
                    let brush = CreateSolidBrush(COLORREF(c));
                    let (l, t) = ((x - wide / 2.0).round() as i32, (y - high / 2.0).round() as i32);
                    FillRect(dc, &RECT { left: l, top: t, right: l + wide as i32, bottom: t + high as i32 }, brush);
                    let _ = DeleteObject(brush.into());
                }
                let _ = EndPaint(w, &p);
            },
            WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => {
                drop(lock);
                return unsafe { DefWindowProcW(w, msg, wp, lp) };
            }
        }
        LRESULT(0)
    }

    pub fn main() {
        let arg = |n: usize| std::env::args().nth(n).unwrap_or_default();
        let now = Instant::now();
        unsafe {
            let me = GetModuleHandleW(None).unwrap().into();
            let class = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: me, lpszClassName: w!("DeskGame"), hCursor: LoadCursorW(None, IDC_ARROW).unwrap(), ..Default::default() };
            RegisterClassW(&class);
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
            let mut r = RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 };
            AdjustWindowRect(&mut r, style, false).unwrap();
            let win = CreateWindowExW(WINDOW_EX_STYLE(0), w!("DeskGame"), w!("Desk game"), style, 140, 120, r.right - r.left, r.bottom - r.top, None, None, Some(me), None).unwrap();
            *GAME.lock().unwrap() = Some(Game { aim: arg(1) == "aim", out: arg(2), seed: 7, target: (100.0, 100.0), since: now, took: Vec::new(), misses: 0, thing: (200.0, 0.0), paddle: 200.0, left: false, right: false, caught: 0, fell: 0, over: false, last: now });
            let _ = ShowWindow(win, SW_SHOW);
            SetTimer(Some(win), 1, 15, None);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
