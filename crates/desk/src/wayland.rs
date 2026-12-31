//! A Wayland desktop. It lets no program see others' windows or act in them
//! by itself, so what there is does it: controls through AT-SPI, which needs
//! no mouse, pictures by `grim` or the desktop's own tool, mouse and keyboard
//! by `ydotool` or `wtype`.

use crate::atspi::Atspi;
use crate::{nix, run_in, run_out, which, Act, Button, Desk, Focus, Node, Picture, Pointer, Rect, Result, Screen, Step, Tree, Window, WindowDo};
use std::process::Command;
use std::time::Duration;

pub struct Wayland {
    at: Option<Atspi>,
    /// What the desktop measures, once a picture has shown it.
    size: Rect,
    frames: Vec<(u64, (String, String))>,
    held: Vec<Step>,
    own: Vec<u32>,
}

/// The kernel's numbers of keys, which `ydotool` takes.
fn code(key: &str) -> Option<u16> {
    let row = |keys: &str, first: u16| keys.chars().position(|c| key.chars().eq([c])).map(|i| first + i as u16);
    row("1234567890-=", 2).or_else(|| row("qwertyuiop[]", 16)).or_else(|| row("asdfghjkl;'`", 30)).or_else(|| row("\\zxcvbnm,./", 43)).or_else(|| Some(match key {
        "esc" => 1,
        "backspace" => 14,
        "tab" => 15,
        "enter" => 28,
        "ctrl" => 29,
        "shift" => 42,
        "rightshift" => 54,
        "alt" => 56,
        "space" => 57,
        "capslock" => 58,
        "f11" => 87,
        "f12" => 88,
        "rightctrl" => 97,
        "printscreen" => 99,
        "altgr" => 100,
        "home" => 102,
        "up" => 103,
        "pageup" => 104,
        "left" => 105,
        "right" => 106,
        "end" => 107,
        "down" => 108,
        "pagedown" => 109,
        "insert" => 110,
        "delete" => 111,
        "mute" => 113,
        "volumedown" => 114,
        "volumeup" => 115,
        "pause" => 119,
        "win" => 125,
        "menu" => 127,
        "nexttrack" => 163,
        "playpause" => 164,
        "prevtrack" => 165,
        k => return k.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=10).contains(n)).map(|n| 58 + n),
    }))
}

/// Names as `wtype` takes them.
fn name(key: &str) -> String {
    match key {
        "enter" => "Return".into(),
        "esc" => "Escape".into(),
        "backspace" => "BackSpace".into(),
        "pageup" => "Prior".into(),
        "pagedown" => "Next".into(),
        k if k.chars().count() > 1 && !k.starts_with('f') => k[..1].to_uppercase() + &k[1..],
        k if k.starts_with('f') && k.len() > 1 => k.to_uppercase(),
        k => k.into(),
    }
}

fn need(tool: &str, does: &str) -> String {
    format!("Wayland lets no program {does} by itself: install {tool}, or act on a control by its [index] or name, which needs no {}", if tool == "grim" { "picture" } else { "mouse" })
}

impl Wayland {
    pub fn open() -> Result<Wayland> {
        Ok(Wayland { at: Atspi::open().ok(), size: Rect::default(), frames: Vec::new(), held: Vec::new(), own: nix::own() })
    }

    fn at(&mut self) -> Result<&mut Atspi> {
        if self.at.is_none() {
            self.at = Atspi::open().ok();
        }
        self.at.as_mut().ok_or_else(|| "the service that names controls (AT-SPI, package at-spi2-core) does not run here".into())
    }

    fn shot(&mut self) -> Result<Picture> {
        let file = std::env::temp_dir().join(format!("meccha-desk-{}.png", std::process::id()));
        let shot = |tool: &str, args: &[&str]| run_out(Command::new(tool).args(args).arg(&file)).and_then(|_| std::fs::read(&file).map_err(|e| e.to_string()));
        let bytes = if which("grim").is_some() {
            run_out(Command::new("grim").args(["-t", "ppm", "-"])).and_then(|b| ppm(&b).ok_or_else(|| "grim gave no picture".into()))
        } else if which("gnome-screenshot").is_some() {
            shot("gnome-screenshot", &["-f"]).and_then(|b| Picture::read(&b))
        } else if which("spectacle").is_some() {
            shot("spectacle", &["-b", "-n", "-f", "-o"]).and_then(|b| Picture::read(&b))
        } else {
            Err(need("grim", "see the screen"))
        };
        let _ = std::fs::remove_file(&file);
        let p = bytes?;
        self.size = Rect::new(0, 0, p.w as i32, p.h as i32);
        Ok(p)
    }

    fn tool(&self, args: &[String]) -> Result<()> {
        if which("ydotool").is_none() {
            return Err(need("ydotool", "move the mouse or press keys"));
        }
        run_out(Command::new("ydotool").args(args)).map(|_| ()).map_err(|e| format!("{e} (is ydotoold running?)"))
    }
}

/// The plainest of picture files.
fn ppm(b: &[u8]) -> Option<Picture> {
    let mut at = 0;
    let mut word = || {
        while b.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let from = at;
        while !b.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        std::str::from_utf8(&b[from..at]).ok().map(|s| (s.to_string(), at + 1))
    };
    if word()?.0 != "P6" {
        return None;
    }
    let (w, h) = (word()?.0.parse().ok()?, word()?.0.parse().ok()?);
    let (_, from) = word()?;
    let rgb = b.get(from..from + w as usize * h as usize * 3)?.to_vec();
    Some(Picture { w, h, rgb })
}

impl Desk for Wayland {
    fn kind(&self) -> &'static str {
        "Wayland"
    }

    fn beside(&self) -> bool {
        false
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        if self.size.empty() {
            self.shot()?;
        }
        Ok(vec![Screen { name: "all screens".into(), rect: self.size, scale: 1.0, main: true }])
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        let place = if self.size.empty() { self.shot().map(|_| self.size).unwrap_or(Rect::new(0, 0, 1, 1)) } else { self.size };
        let frames = self.at()?.frames(None);
        let mut out = Vec::new();
        for f in frames.into_iter().filter(|f| !f.title.is_empty() || f.active) {
            let id = match self.frames.iter().find(|(_, at)| *at == f.at) {
                Some((id, _)) => *id,
                None => {
                    let id = self.frames.len() as u64 + 1;
                    self.frames.push((id, f.at.clone()));
                    id
                }
            };
            // Where it lies nobody tells: anywhere on the screen.
            out.push(Window { id, title: f.title, program: f.program, file: nix::file_of(f.pid), pid: f.pid, rect: place, minimised: f.minimised, front: f.active, ..Window::default() });
        }
        out.sort_by_key(|w| !w.front);
        Ok(out)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        let frame = self.frames.iter().find(|(id, _)| *id == window).map(|f| f.1.clone()).ok_or("that window is closed")?;
        Ok(self.at()?.tree(&frame, most))
    }

    fn more(&mut self, window: u64, most: Duration) -> Result<usize> {
        let Some(frame) = self.frames.iter().find(|(id, _)| *id == window).map(|f| f.1.clone()) else { return Ok(0) };
        Ok(self.at()?.more(&frame, most))
    }

    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        Ok(self.at()?.node(id))
    }

    fn focus(&mut self) -> Result<Focus> {
        let window = self.windows()?.into_iter().find(|w| w.front).map_or(0, |w| w.id);
        let node = crate::sweep::focused(self, window);
        Ok(Focus { window, secret: node.as_ref().is_some_and(|n| n.secret), node })
    }

    fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        self.at()?.act(id, act)
    }

    fn capture(&mut self, area: Rect) -> Result<Picture> {
        let all = self.shot()?;
        Ok(if area.empty() { all } else { all.cut(area) })
    }

    fn pointer(&mut self) -> Result<Pointer> {
        // Nobody tells where it is.
        Ok(Pointer { hidden: true, ..Pointer::default() })
    }

    fn input(&mut self, steps: &[Step]) -> Result<()> {
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for s in steps {
            match s {
                Step::Move { x, y } => self.tool(&words(&["mousemove", "--absolute", "-x", &x.to_string(), "-y", &y.to_string()]))?,
                Step::MoveBy { x, y } => self.tool(&words(&["mousemove", "-x", &x.to_string(), "-y", &y.to_string()]))?,
                Step::Down { button, .. } | Step::Up { button, .. } => {
                    let down = matches!(s, Step::Down { .. });
                    let b = match button {
                        Button::Left => 0,
                        Button::Right => 1,
                        Button::Middle => 2,
                    } | if down { 0x40 } else { 0x80 };
                    self.tool(&words(&["click", &format!("0x{b:02X}")]))?;
                    self.held.retain(|h| !matches!(h, Step::Down { button: o, .. } if o == button));
                    if down {
                        self.held.push(s.clone());
                    }
                }
                Step::Wheel { down, right } => self.tool(&words(&["mousemove", "--wheel", "-x", &right.to_string(), "-y", &(-down).to_string()]))?,
                Step::Press { key } | Step::Let { key } => {
                    let down = matches!(s, Step::Press { .. });
                    if which("ydotool").is_some() {
                        let c = code(&key.to_lowercase()).ok_or_else(|| format!("ydotool has no key \"{key}\""))?;
                        self.tool(&words(&["key", &format!("{c}:{}", down as u8)]))?;
                    } else if which("wtype").is_some() {
                        let held = match key.as_str() {
                            "ctrl" | "shift" | "alt" => Some(key.as_str()),
                            "win" => Some("logo"),
                            _ => None,
                        };
                        // wtype lets go of everything when it ends: what is
                        // held goes along with the key itself.
                        if down && held.is_none() {
                            let mods: Vec<String> = self.held.iter().filter_map(|h| if let Step::Press { key } = h { Some(if key == "win" { "logo".into() } else { key.clone() }) } else { None }).collect();
                            let mut args: Vec<String> = mods.iter().flat_map(|m| ["-M".to_string(), m.clone()]).collect();
                            args.extend(["-k".to_string(), name(key)]);
                            args.extend(mods.iter().rev().flat_map(|m| ["-m".to_string(), m.clone()]));
                            run_out(Command::new("wtype").args(&args))?;
                        }
                    } else {
                        return Err(need("ydotool or wtype", "press keys"));
                    }
                    self.held.retain(|h| !matches!(h, Step::Press { key: o } if o == key));
                    if down {
                        self.held.push(s.clone());
                    }
                }
                Step::Text { text } => {
                    if which("wtype").is_some() {
                        run_out(Command::new("wtype").arg("--").arg(text))?;
                    } else {
                        self.tool(&words(&["type", "--", text]))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
        let title = self.windows()?.into_iter().find(|w| w.id == id).ok_or("that window is closed")?;
        if what == WindowDo::Focus && title.front {
            return Ok(());
        }
        let frame = self.frames.iter().find(|(i, _)| *i == id).map(|f| f.1.clone()).ok_or("that window is closed")?;
        if what == WindowDo::Focus && self.at()?.act(&format!("{}|{}", frame.0, frame.1), &Act::Focus)? {
            return Ok(());
        }
        Err("Wayland lets no program change another's window: do it with the desktop's keys (key), or ask the person".into())
    }

    fn open(&mut self, name: &str, args: &[String]) -> Result<()> {
        // Programs look for whoever reads controls while they start.
        let _ = self.at();
        nix::open(name, args)
    }

    fn clipboard(&mut self) -> Result<String> {
        if which("wl-paste").is_none() {
            return Err(need("wl-clipboard", "read the clipboard"));
        }
        // It fails when there is nothing.
        Ok(run_out(Command::new("wl-paste").args(["--no-newline", "--type", "text"])).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default())
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        if which("wl-copy").is_none() {
            return Err(need("wl-clipboard", "fill the clipboard"));
        }
        run_in(&mut Command::new("wl-copy"), text)
    }

    fn own(&mut self) -> Vec<u32> {
        self.own.clone()
    }

    fn closed(&mut self) -> Option<String> {
        Atspi::locked().then(|| "the screen is locked".into())
    }

    fn release(&mut self) {
        for s in std::mem::take(&mut self.held).into_iter().rev() {
            let _ = match s {
                Step::Down { button, count } => self.input(&[Step::Up { button, count }]),
                Step::Press { key } => self.input(&[Step::Let { key }]),
                _ => Ok(()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_kernels_numbers() {
        assert_eq!((code("a"), code("1"), code("z"), code("f1"), code("f10"), code("enter"), code("ü")), (Some(30), Some(2), Some(44), Some(59), Some(68), Some(28), None));
        assert_eq!((name("enter"), name("f5"), name("a"), name("left")), ("Return".into(), "F5".into(), "a".into(), "Left".to_string()));
    }

    #[test]
    fn a_plain_picture_is_read() {
        let p = ppm(b"P6\n2 1\n255\n\x01\x02\x03\x04\x05\x06").unwrap();
        assert_eq!((p.w, p.h, p.rgb), (2, 1, vec![1, 2, 3, 4, 5, 6]));
    }
}
