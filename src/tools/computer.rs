//! `Computer`: desktop control — screenshots (returned as images), mouse
//! and keyboard — for GUI apps, visual checks and anything without an API.
//! Offered wherever there is a desktop (`registry::desktop_here`).
//!
//! Backends, picked by the platform (or `backend`):
//! - X11: the X protocol spoken directly over the display socket (GetImage
//!   for screenshots, the XTEST extension for input), no tools needed.
//! - Wayland: `grim` for screenshots, `ydotool`/`wtype` for input.
//! - Windows and WSL: PowerShell (System.Drawing, user32, SendKeys).
//! - macOS: `screencapture`, and `cliclick` for input.
//!
//! Screenshots are scaled to at most 1568 pixels on the longest side and
//! coordinates the model gives are in that image's pixels; they are scaled
//! back to the screen's.

use super::registry::Access;
use super::{ToolContext, ToolOutcome};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const MAX_SIDE: u32 = 1568;

/// The last screenshot's scale per (session, backend): shown = screen × scale.
static SCALES: Mutex<Option<HashMap<String, f64>>> = Mutex::new(None);

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Computer",
        "Control the desktop: take a screenshot (returned as an image), move and click the mouse, type text, press keys and key combinations, scroll and drag. Coordinates are pixels of the latest screenshot as you see it (take one first). Use it for GUI apps and visual checks that have no command-line or API route; prefer Bash, Read and the browser tools when they can do the job. Actions: screenshot, click (x, y, button left|right|middle, double), move (x, y), drag (x, y, to_x, to_y), scroll (x, y, direction up|down|left|right, amount), type (text), key (keys, e.g. \"ctrl+s\", \"Return\", \"alt+tab\"), cursor. After an action a fresh screenshot is attached unless screenshot_after is false.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["screenshot", "click", "move", "drag", "scroll", "type", "key", "cursor"]},
                "x": {"type": "integer"}, "y": {"type": "integer"},
                "to_x": {"type": "integer"}, "to_y": {"type": "integer"},
                "button": {"type": "string", "enum": ["left", "right", "middle"]},
                "double": {"type": "boolean"},
                "direction": {"type": "string", "enum": ["up", "down", "left", "right"]},
                "amount": {"type": "integer", "minimum": 1, "maximum": 50, "description": "scroll: wheel steps (default 3)."},
                "text": {"type": "string", "description": "type: the text to type."},
                "keys": {"type": "string", "description": "key: a key or combination, e.g. Return, ctrl+c, ctrl+shift+t, alt+F4."},
                "screenshot_after": {"type": "boolean", "description": "Attach a screenshot after the action (default true)."},
                "backend": {"type": "string", "enum": ["auto", "x11", "wayland", "windows", "macos"], "description": "Default auto (by platform)."},
                "display": {"type": "string", "description": "X11 display to use (default $DISPLAY)."}
            },
            "required": ["action"]
        }),
    )
}

pub fn access(input: &Value) -> Access {
    match input.get("action").and_then(|v| v.as_str()).unwrap_or("") {
        "screenshot" | "cursor" => Access::ReadOnly,
        _ => Access::Ask,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    X11,
    Wayland,
    Windows,
    MacOs,
}

fn is_wsl() -> bool {
    cfg!(target_os = "linux") && std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|r| r.to_ascii_lowercase().contains("microsoft")).unwrap_or(false)
}

fn pick(input: &Value) -> Result<Backend, String> {
    match input.get("backend").and_then(|v| v.as_str()).unwrap_or("auto") {
        "x11" => Ok(Backend::X11),
        "wayland" => Ok(Backend::Wayland),
        "windows" => Ok(Backend::Windows),
        "macos" => Ok(Backend::MacOs),
        _ => {
            if cfg!(target_os = "macos") {
                Ok(Backend::MacOs)
            } else if cfg!(windows) || (is_wsl() && super::sandbox::which("powershell.exe").is_some() && input.get("display").is_none()) {
                // In WSL the desktop people mean is Windows'.
                Ok(Backend::Windows)
            } else if input.get("display").is_some() || std::env::var_os("DISPLAY").is_some() {
                Ok(Backend::X11)
            } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                Ok(Backend::Wayland)
            } else {
                Err("No desktop found: no DISPLAY or WAYLAND_DISPLAY here (a headless machine or an SSH session). Computer needs a graphical session.".into())
            }
        }
    }
}

fn key_of(ctx: &ToolContext, backend: Backend, input: &Value) -> String {
    format!("{}|{backend:?}|{}", ctx.session_id, input.get("display").and_then(|v| v.as_str()).unwrap_or(""))
}

/// An action, in screen pixels.
#[derive(Debug, Clone)]
pub(crate) enum Act {
    Move(i32, i32),
    Click { x: i32, y: i32, button: u8, double: bool },
    Drag(i32, i32, i32, i32),
    Scroll { x: i32, y: i32, dir: &'static str, amount: u32 },
    Type(String),
    Key(Vec<String>),
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(run_unboxed(ctx, input))
}

async fn run_unboxed(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let backend = match pick(input) {
        Ok(b) => b,
        Err(e) => return ToolOutcome::err(e),
    };
    let action = input.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let display = input.get("display").and_then(|v| v.as_str()).map(str::to_string).or_else(|| std::env::var("DISPLAY").ok()).unwrap_or_default();
    let key = key_of(ctx, backend, input);
    let scale = || SCALES.lock().unwrap().as_ref().and_then(|m| m.get(&key).copied());
    if action == "screenshot" {
        return screenshot(backend, &display, &key, "Screenshot").await;
    }
    if action == "cursor" {
        let d = display.clone();
        let pos = tokio::task::spawn_blocking(move || cursor(backend, &d)).await.unwrap_or_else(|e| Err(e.to_string()));
        return match pos {
            Ok((x, y)) => {
                let s = scale().unwrap_or(1.0);
                ToolOutcome::ok(format!("Cursor at {}, {} (screenshot pixels; screen {x}, {y}).", (x as f64 * s).round(), (y as f64 * s).round()))
            }
            Err(e) => ToolOutcome::err(e),
        };
    }
    let Some(s) = scale() else {
        return ToolOutcome::err("Take a screenshot first: coordinates are pixels of the latest screenshot.");
    };
    let pt = |kx: &str, ky: &str| -> Option<(i32, i32)> {
        let x = input.get(kx)?.as_f64()?;
        let y = input.get(ky)?.as_f64()?;
        Some(((x / s).round() as i32, (y / s).round() as i32))
    };
    let need = |p: Option<(i32, i32)>, what: &str| p.ok_or_else(|| format!("{action} needs {what}."));
    let act = match action.as_str() {
        "move" => need(pt("x", "y"), "x and y").map(|(x, y)| Act::Move(x, y)),
        "click" => need(pt("x", "y"), "x and y").map(|(x, y)| Act::Click {
            x,
            y,
            button: match input.get("button").and_then(|v| v.as_str()).unwrap_or("left") {
                "right" => 3,
                "middle" => 2,
                _ => 1,
            },
            double: input.get("double").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
        "drag" => need(pt("x", "y"), "x and y").and_then(|(x, y)| need(pt("to_x", "to_y"), "to_x and to_y").map(|(tx, ty)| Act::Drag(x, y, tx, ty))),
        "scroll" => need(pt("x", "y"), "x and y").map(|(x, y)| Act::Scroll {
            x,
            y,
            dir: match input.get("direction").and_then(|v| v.as_str()).unwrap_or("down") {
                "up" => "up",
                "left" => "left",
                "right" => "right",
                _ => "down",
            },
            amount: input.get("amount").and_then(|v| v.as_u64()).unwrap_or(3).clamp(1, 50) as u32,
        }),
        "type" => match input.get("text").and_then(|v| v.as_str()) {
            Some(t) if !t.is_empty() => Ok(Act::Type(t.to_string())),
            _ => Err("type needs text.".into()),
        },
        "key" => match input.get("keys").and_then(|v| v.as_str()).map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => Ok(Act::Key(k.split('+').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect())),
            None => Err("key needs keys, e.g. \"ctrl+s\".".into()),
        },
        other => Err(format!("Unknown Computer action '{other}'.")),
    };
    let act = match act {
        Ok(a) => a,
        Err(e) => return ToolOutcome::err(e),
    };
    let d = display.clone();
    let what = format!("{act:?}");
    let done = tokio::task::spawn_blocking(move || perform(backend, &d, &act)).await.unwrap_or_else(|e| Err(e.to_string()));
    if let Err(e) = done {
        return ToolOutcome::err(e);
    }
    if input.get("screenshot_after").and_then(|v| v.as_bool()).unwrap_or(true) {
        tokio::time::sleep(Duration::from_millis(400)).await;
        return screenshot(backend, &display, &key, &format!("Done: {action}. Screenshot after it")).await;
    }
    let _ = what;
    ToolOutcome::ok(format!("Done: {action}."))
}

async fn screenshot(backend: Backend, display: &str, key: &str, label: &str) -> ToolOutcome {
    let d = display.to_string();
    let shot = tokio::task::spawn_blocking(move || capture(backend, &d)).await.unwrap_or_else(|e| Err(e.to_string()));
    let img = match shot {
        Ok(i) => i,
        Err(e) => return ToolOutcome::err(e),
    };
    let (w, h) = (img.width(), img.height());
    let scale = (MAX_SIDE as f64 / w.max(h) as f64).min(1.0);
    let shown = if scale < 1.0 { img.resize_exact(((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1), image::imageops::FilterType::Triangle) } else { img };
    SCALES.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.to_string(), scale);
    let mut buf = std::io::Cursor::new(Vec::new());
    if let Err(e) = shown.write_to(&mut buf, image::ImageFormat::Png) {
        return ToolOutcome::err(format!("could not encode the screenshot: {e}"));
    }
    let data = buf.into_inner();
    let size_note = if scale < 1.0 { format!("screen {w}x{h}, shown at {}x{}", shown.width(), shown.height()) } else { format!("{w}x{h}") };
    ToolOutcome {
        output: format!("{label} ({size_note}; {backend:?}). Give coordinates in this image's pixels. {}", super::fs_tools::IMAGE_ATTACHED),
        is_error: false,
        image: Some(super::picture::block(&data, "image/png", "screen".into(), shown.width(), shown.height())),
    }
}

fn capture(backend: Backend, display: &str) -> Result<image::DynamicImage, String> {
    match backend {
        Backend::X11 => x11::Conn::open(display)?.screenshot(),
        Backend::Wayland => {
            let exe = super::sandbox::which("grim").ok_or("Wayland screenshots need `grim` (install it), or run under X11/XWayland with DISPLAY set.")?;
            decode(&run_out(std::process::Command::new(exe).arg("-"))?)
        }
        Backend::MacOs => {
            let file = std::env::temp_dir().join(format!("meccha-shot-{}.png", uuid::Uuid::new_v4().simple()));
            run_out(std::process::Command::new("screencapture").args(["-x", "-t", "png"]).arg(&file))?;
            let bytes = std::fs::read(&file).map_err(|e| format!("screencapture wrote nothing: {e} (grant Screen Recording permission to the terminal)"))?;
            let _ = std::fs::remove_file(&file);
            decode(&bytes)
        }
        Backend::Windows => {
            let out = powershell(&format!("{WIN_PRELUDE}\n{WIN_SHOT}"))?;
            let b64: String = out.chars().filter(|c| !c.is_whitespace()).collect();
            decode(&decode_base64(&b64))
        }
    }
}

fn decode(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    image::load_from_memory(bytes).map_err(|e| format!("could not read the screenshot: {e}"))
}

fn run_out(cmd: &mut std::process::Command) -> Result<Vec<u8>, String> {
    let out = cmd.output().map_err(|e| format!("{e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn cursor(backend: Backend, display: &str) -> Result<(i32, i32), String> {
    match backend {
        Backend::X11 => x11::Conn::open(display)?.pointer(),
        Backend::Windows => {
            let out = powershell(&format!("{WIN_PRELUDE}\n$p=[System.Windows.Forms.Cursor]::Position; \"$($p.X),$($p.Y)\""))?;
            let (x, y) = out.trim().split_once(',').ok_or("no cursor position")?;
            Ok((x.trim().parse().map_err(|_| "bad x")?, y.trim().parse().map_err(|_| "bad y")?))
        }
        Backend::MacOs => {
            let exe = super::sandbox::which("cliclick").ok_or("cursor position on macOS needs `cliclick` (brew install cliclick).")?;
            let out = String::from_utf8_lossy(&run_out(std::process::Command::new(exe).arg("p"))?).to_string();
            let (x, y) = out.trim().split_once(',').ok_or("no cursor position")?;
            Ok((x.trim().parse().map_err(|_| "bad x")?, y.trim().parse().map_err(|_| "bad y")?))
        }
        Backend::Wayland => Err("Wayland does not let clients read the cursor position.".into()),
    }
}

fn perform(backend: Backend, display: &str, act: &Act) -> Result<(), String> {
    match backend {
        Backend::X11 => x11::Conn::open(display)?.perform(act),
        Backend::Windows => powershell(&format!("{WIN_PRELUDE}\n{}", windows_script(act)?)).map(|_| ()),
        Backend::MacOs => macos(act),
        Backend::Wayland => wayland(act),
    }
}

// ───────────────────────────── Windows / WSL ─────────────────────────────

const WIN_PRELUDE: &str = r#"$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class MecchaInput {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, int data, UIntPtr extra);
}
"@
[void][MecchaInput]::SetProcessDPIAware()"#;

const WIN_SHOT: &str = r#"$b=[System.Windows.Forms.SystemInformation]::VirtualScreen
$bmp=New-Object System.Drawing.Bitmap $b.Width,$b.Height
$g=[System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Left,$b.Top,0,0,$bmp.Size)
$ms=New-Object IO.MemoryStream; $bmp.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png)
[Convert]::ToBase64String($ms.ToArray())"#;

fn powershell(script: &str) -> Result<String, String> {
    let exe = if cfg!(windows) { "powershell.exe".into() } else { super::sandbox::which("powershell.exe").ok_or("powershell.exe is not reachable (WSL interop off?)")?.to_string_lossy().to_string() };
    let out = std::process::Command::new(exe).args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", "-"]).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().and_then(|mut child| {
        use std::io::Write;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(script.as_bytes())?;
        }
        child.wait_with_output()
    });
    let out = out.map_err(|e| format!("powershell: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!("powershell failed: {}", String::from_utf8_lossy(&out.stderr).lines().take(6).collect::<Vec<_>>().join(" ")))
    }
}

/// SendKeys text: its special characters braced.
pub fn sendkeys_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '+' | '^' | '%' | '~' | '(' | ')' | '{' | '}' | '[' | ']' => out.push_str(&format!("{{{c}}}")),
            '\n' => out.push_str("{ENTER}"),
            '\t' => out.push_str("{TAB}"),
            c => out.push(c),
        }
    }
    out
}

/// A combination like ["ctrl", "shift", "t"] in SendKeys syntax.
pub fn sendkeys_combo(keys: &[String]) -> Result<String, String> {
    let mut prefix = String::new();
    let mut main = String::new();
    for k in keys {
        match k.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => prefix.push('^'),
            "shift" => prefix.push('+'),
            "alt" => prefix.push('%'),
            "super" | "win" | "cmd" | "meta" => return Err("the Windows key cannot be sent with SendKeys".into()),
            name => {
                main = match name {
                    "return" | "enter" => "{ENTER}".into(),
                    "tab" => "{TAB}".into(),
                    "escape" | "esc" => "{ESC}".into(),
                    "backspace" => "{BACKSPACE}".into(),
                    "delete" | "del" => "{DELETE}".into(),
                    "home" => "{HOME}".into(),
                    "end" => "{END}".into(),
                    "up" => "{UP}".into(),
                    "down" => "{DOWN}".into(),
                    "left" => "{LEFT}".into(),
                    "right" => "{RIGHT}".into(),
                    "pageup" | "page_up" => "{PGUP}".into(),
                    "pagedown" | "page_down" => "{PGDN}".into(),
                    "space" => " ".into(),
                    f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=16).contains(&n)) => format!("{{{}}}", f.to_ascii_uppercase()),
                    c if c.chars().count() == 1 => sendkeys_text(c),
                    other => return Err(format!("unknown key '{other}'")),
                }
            }
        }
    }
    Ok(format!("{prefix}{main}"))
}

fn windows_script(act: &Act) -> Result<String, String> {
    let click = |b: u8| match b {
        3 => (0x8, 0x10),
        2 => (0x20, 0x40),
        _ => (0x2, 0x4),
    };
    Ok(match act {
        Act::Move(x, y) => format!("[void][MecchaInput]::SetCursorPos({x},{y})"),
        Act::Click { x, y, button, double } => {
            let (d, u) = click(*button);
            let one = format!("[MecchaInput]::mouse_event({d},0,0,0,[UIntPtr]::Zero); [MecchaInput]::mouse_event({u},0,0,0,[UIntPtr]::Zero)");
            format!("[void][MecchaInput]::SetCursorPos({x},{y}); {one}{}", if *double { format!("; Start-Sleep -Milliseconds 60; {one}") } else { String::new() })
        }
        Act::Drag(x, y, tx, ty) => format!("[void][MecchaInput]::SetCursorPos({x},{y}); [MecchaInput]::mouse_event(2,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 80; [void][MecchaInput]::SetCursorPos({tx},{ty}); Start-Sleep -Milliseconds 80; [MecchaInput]::mouse_event(4,0,0,0,[UIntPtr]::Zero)"),
        Act::Scroll { x, y, dir, amount } => {
            let (flag, delta) = match *dir {
                "up" => (0x800, 120),
                "down" => (0x800, -120),
                "left" => (0x1000, -120),
                _ => (0x1000, 120),
            };
            format!("[void][MecchaInput]::SetCursorPos({x},{y}); 1..{amount} | % {{ [MecchaInput]::mouse_event({flag},0,0,{delta},[UIntPtr]::Zero) }}")
        }
        Act::Type(text) => format!("[System.Windows.Forms.SendKeys]::SendWait('{}')", sendkeys_text(text).replace('\'', "''")),
        Act::Key(keys) => format!("[System.Windows.Forms.SendKeys]::SendWait('{}')", sendkeys_combo(keys)?.replace('\'', "''")),
    })
}

// ───────────────────────────── macOS / Wayland ─────────────────────────────

fn macos(act: &Act) -> Result<(), String> {
    let exe = super::sandbox::which("cliclick").ok_or("Mouse and keyboard on macOS need `cliclick` (brew install cliclick) and Accessibility permission for the terminal.")?;
    let args: Vec<String> = match act {
        Act::Move(x, y) => vec![format!("m:{x},{y}")],
        Act::Click { x, y, button, double } => vec![match (button, double) {
            (3, _) => format!("rc:{x},{y}"),
            (_, true) => format!("dc:{x},{y}"),
            _ => format!("c:{x},{y}"),
        }],
        Act::Drag(x, y, tx, ty) => vec![format!("dd:{x},{y}"), format!("du:{tx},{ty}")],
        Act::Scroll { .. } => return Err("scrolling on macOS is not supported by cliclick; use key pageup/pagedown".into()),
        Act::Type(text) => vec![format!("t:{text}")],
        Act::Key(keys) => {
            let mods: Vec<&str> = keys.iter().filter_map(|k| match k.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => Some("ctrl"),
                "shift" => Some("shift"),
                "alt" | "option" => Some("alt"),
                "cmd" | "command" | "super" | "meta" => Some("cmd"),
                _ => None,
            }).collect();
            let main = keys.last().cloned().unwrap_or_default().to_ascii_lowercase();
            let main = match main.as_str() {
                "return" | "enter" => "kp:return".to_string(),
                "escape" | "esc" => "kp:esc".to_string(),
                "tab" => "kp:tab".to_string(),
                "backspace" | "delete" => "kp:delete".to_string(),
                "up" | "down" | "left" | "right" => format!("kp:arrow-{main}"),
                "space" => "kp:space".to_string(),
                c if c.chars().count() == 1 => format!("t:{c}"),
                other => format!("kp:{other}"),
            };
            let mut a = Vec::new();
            if !mods.is_empty() {
                a.push(format!("kd:{}", mods.join(",")));
            }
            a.push(main);
            if !mods.is_empty() {
                a.push(format!("ku:{}", mods.join(",")));
            }
            a
        }
    };
    run_out(std::process::Command::new(exe).args(&args)).map(|_| ())
}

fn wayland(act: &Act) -> Result<(), String> {
    let ydotool = super::sandbox::which("ydotool");
    let wtype = super::sandbox::which("wtype");
    let need_y = || ydotool.clone().ok_or("Mouse input on Wayland needs `ydotool` (with ydotoold running).".to_string());
    match act {
        Act::Move(x, y) => run_out(std::process::Command::new(need_y()?).args(["mousemove", "--absolute", "-x", &x.to_string(), "-y", &y.to_string()])).map(|_| ()),
        Act::Click { x, y, button, double } => {
            let y_exe = need_y()?;
            run_out(std::process::Command::new(&y_exe).args(["mousemove", "--absolute", "-x", &x.to_string(), "-y", &y.to_string()]))?;
            let code = match button {
                3 => "0xC1",
                2 => "0xC2",
                _ => "0xC0",
            };
            let mut args = vec!["click".to_string()];
            if *double {
                args.extend(["--repeat".into(), "2".into()]);
            }
            args.push(code.into());
            run_out(std::process::Command::new(&y_exe).args(&args)).map(|_| ())
        }
        Act::Drag(x, y, tx, ty) => {
            let y_exe = need_y()?;
            run_out(std::process::Command::new(&y_exe).args(["mousemove", "--absolute", "-x", &x.to_string(), "-y", &y.to_string()]))?;
            run_out(std::process::Command::new(&y_exe).args(["click", "0x40"]))?;
            run_out(std::process::Command::new(&y_exe).args(["mousemove", "--absolute", "-x", &tx.to_string(), "-y", &ty.to_string()]))?;
            run_out(std::process::Command::new(&y_exe).args(["click", "0x80"])).map(|_| ())
        }
        Act::Scroll { dir, amount, .. } => {
            let (axis, n) = match *dir {
                "up" => ("-y", -(*amount as i64)),
                "down" => ("-y", *amount as i64),
                "left" => ("-x", -(*amount as i64)),
                _ => ("-x", *amount as i64),
            };
            run_out(std::process::Command::new(need_y()?).args(["mousemove", "--wheel", axis, &n.to_string()])).map(|_| ())
        }
        Act::Type(text) => match (&wtype, &ydotool) {
            (Some(w), _) => run_out(std::process::Command::new(w).arg(text)).map(|_| ()),
            (None, Some(y)) => run_out(std::process::Command::new(y).args(["type", text])).map(|_| ()),
            _ => Err("Typing on Wayland needs `wtype` or `ydotool`.".into()),
        },
        Act::Key(keys) => {
            let w = wtype.clone().ok_or("Key combinations on Wayland need `wtype`.")?;
            let mut args: Vec<String> = Vec::new();
            let mut mods = Vec::new();
            for k in &keys[..keys.len().saturating_sub(1)] {
                let m = match k.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => "ctrl",
                    "shift" => "shift",
                    "alt" => "alt",
                    "super" | "win" | "meta" | "cmd" => "logo",
                    other => return Err(format!("unknown modifier '{other}'")),
                };
                args.extend(["-M".into(), m.into()]);
                mods.push(m);
            }
            let main = keys.last().cloned().unwrap_or_default();
            if main.chars().count() == 1 {
                args.push(main);
            } else {
                args.extend(["-k".into(), x11::keysym_name(&main).unwrap_or(&main).to_string()]);
            }
            for m in mods.iter().rev() {
                args.extend(["-m".into(), m.to_string()]);
            }
            run_out(std::process::Command::new(w).args(&args)).map(|_| ())
        }
    }
}

fn decode_base64(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

// ───────────────────────────── X11 ─────────────────────────────

/// Just enough of the X11 protocol for screenshots (GetImage) and input
/// (XTEST FakeInput), spoken over the display's socket.
pub(crate) mod x11 {
    use super::Act;
    use std::io::{Read, Write};

    trait Stream: Read + Write {}
    impl<T: Read + Write> Stream for T {}

    pub struct Conn {
        stream: Box<dyn Stream>,
        seq: u16,
        root: u32,
        width: u16,
        height: u16,
        depth: u8,
        bpp: u8,
        masks: (u32, u32, u32),
        min_keycode: u8,
        max_keycode: u8,
    }

    fn le16(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([b[at], b[at + 1]])
    }
    fn le32(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }
    fn pad(n: usize) -> usize {
        (4 - n % 4) % 4
    }

    /// (host, display number) from ":1", ":1.0", "host:1".
    fn parse_display(display: &str) -> Result<(String, u32), String> {
        let (host, rest) = display.rsplit_once(':').ok_or_else(|| format!("'{display}' is not an X display like :0"))?;
        let number = rest.split('.').next().unwrap_or("").parse().map_err(|_| format!("'{display}' is not an X display like :0"))?;
        Ok((host.trim_start_matches("unix").to_string(), number))
    }

    /// The MIT-MAGIC-COOKIE-1 for display `number`, from the Xauthority file.
    fn cookie(number: u32) -> Option<Vec<u8>> {
        let path = std::env::var_os("XAUTHORITY").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".Xauthority")))?;
        let data = std::fs::read(path).ok()?;
        let mut at = 0;
        let field = |at: &mut usize| -> Option<Vec<u8>> {
            let len = u16::from_be_bytes([*data.get(*at)?, *data.get(*at + 1)?]) as usize;
            let v = data.get(*at + 2..*at + 2 + len)?.to_vec();
            *at += 2 + len;
            Some(v)
        };
        while at + 2 <= data.len() {
            at += 2; // family
            let _address = field(&mut at)?;
            let num = field(&mut at)?;
            let name = field(&mut at)?;
            let value = field(&mut at)?;
            let matches = num.is_empty() || String::from_utf8_lossy(&num) == number.to_string();
            if matches && name == b"MIT-MAGIC-COOKIE-1" {
                return Some(value);
            }
        }
        None
    }

    impl Conn {
        pub fn open(display: &str) -> Result<Conn, String> {
            // An X server resetting after its last client left closes new
            // connections mid-setup for a moment: try again briefly.
            let mut tries = 0;
            loop {
                match Self::open_once(display) {
                    Err(e) if e.starts_with("X setup:") && tries < 5 => {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    other => return other,
                }
            }
        }

        fn open_once(display: &str) -> Result<Conn, String> {
            if display.is_empty() {
                return Err("No X display: DISPLAY is not set.".into());
            }
            let (host, number) = parse_display(display)?;
            let stream: Box<dyn Stream> = if host.is_empty() {
                #[cfg(unix)]
                {
                    let path = format!("/tmp/.X11-unix/X{number}");
                    match std::os::unix::net::UnixStream::connect(&path) {
                        Ok(s) => Box::new(s),
                        Err(first) => {
                            #[cfg(target_os = "linux")]
                            {
                                use std::os::linux::net::SocketAddrExt;
                                let addr = std::os::unix::net::SocketAddr::from_abstract_name(path.as_bytes()).map_err(|e| e.to_string())?;
                                Box::new(std::os::unix::net::UnixStream::connect_addr(&addr).map_err(|_| format!("cannot connect to X display {display}: {first}"))?)
                            }
                            #[cfg(not(target_os = "linux"))]
                            return Err(format!("cannot connect to X display {display}: {first}"));
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    Box::new(std::net::TcpStream::connect(("127.0.0.1", 6000 + number as u16)).map_err(|e| format!("cannot connect to X display {display}: {e}"))?)
                }
            } else {
                Box::new(std::net::TcpStream::connect((host.as_str(), 6000 + number as u16)).map_err(|e| format!("cannot connect to X display {display}: {e}"))?)
            };
            let mut conn = Conn { stream, seq: 0, root: 0, width: 0, height: 0, depth: 0, bpp: 32, masks: (0xff0000, 0xff00, 0xff), min_keycode: 8, max_keycode: 255 };
            conn.setup(number)?;
            Ok(conn)
        }

        fn setup(&mut self, number: u32) -> Result<(), String> {
            let auth = cookie(number);
            let name: &[u8] = if auth.is_some() { b"MIT-MAGIC-COOKIE-1" } else { b"" };
            let data = auth.unwrap_or_default();
            let mut req = vec![b'l', 0];
            req.extend(11u16.to_le_bytes());
            req.extend(0u16.to_le_bytes());
            req.extend((name.len() as u16).to_le_bytes());
            req.extend((data.len() as u16).to_le_bytes());
            req.extend([0, 0]);
            req.extend(name);
            req.extend(vec![0; pad(name.len())]);
            req.extend(&data);
            req.extend(vec![0; pad(data.len())]);
            self.stream.write_all(&req).map_err(|e| e.to_string())?;
            let mut head = [0u8; 8];
            self.stream.read_exact(&mut head).map_err(|e| format!("X setup: {e}"))?;
            let extra = le16(&head, 6) as usize * 4;
            let mut body = vec![0u8; extra];
            self.stream.read_exact(&mut body).map_err(|e| format!("X setup: {e}"))?;
            if head[0] != 1 {
                let reason = String::from_utf8_lossy(&body[..(head[1] as usize).min(body.len())]).to_string();
                return Err(format!("the X server refused the connection: {reason}"));
            }
            // `body` starts at byte 8 of the reply.
            let vendor_len = le16(&body, 16) as usize;
            let screens = body[20];
            let formats = body[21] as usize;
            self.min_keycode = body[26];
            self.max_keycode = body[27];
            let mut at = 32 + vendor_len + pad(vendor_len);
            let mut pixmap_formats = Vec::new();
            for _ in 0..formats {
                pixmap_formats.push((body[at], body[at + 1]));
                at += 8;
            }
            if screens == 0 {
                return Err("the X server has no screens".into());
            }
            self.root = le32(&body, at);
            self.width = le16(&body, at + 20);
            self.height = le16(&body, at + 22);
            let root_visual = le32(&body, at + 32);
            self.depth = body[at + 38];
            let depths = body[at + 39];
            at += 40;
            for _ in 0..depths {
                let visuals = le16(&body, at + 2) as usize;
                at += 8;
                for _ in 0..visuals {
                    if le32(&body, at) == root_visual {
                        self.masks = (le32(&body, at + 8), le32(&body, at + 12), le32(&body, at + 16));
                    }
                    at += 24;
                }
            }
            self.bpp = pixmap_formats.iter().find(|(d, _)| *d == self.depth).map(|(_, b)| *b).unwrap_or(32);
            Ok(())
        }

        fn send(&mut self, req: &[u8]) -> Result<u16, String> {
            self.stream.write_all(req).map_err(|e| e.to_string())?;
            self.seq = self.seq.wrapping_add(1);
            Ok(self.seq)
        }

        /// Read until the reply (or error) for `seq`; events are skipped.
        fn reply(&mut self, seq: u16) -> Result<Vec<u8>, String> {
            loop {
                let mut head = [0u8; 32];
                self.stream.read_exact(&mut head).map_err(|e| e.to_string())?;
                match head[0] {
                    0 => {
                        let code = head[1];
                        if le16(&head, 2) == seq || seq == 0 {
                            return Err(format!("X error {code} (request {})", head[10]));
                        }
                    }
                    1 => {
                        let extra = le32(&head, 4) as usize * 4;
                        let mut out = head.to_vec();
                        let mut more = vec![0u8; extra];
                        self.stream.read_exact(&mut more).map_err(|e| e.to_string())?;
                        out.extend(more);
                        if le16(&head, 2) == seq {
                            return Ok(out);
                        }
                    }
                    _ => {}
                }
            }
        }

        fn sync(&mut self) -> Result<(), String> {
            let seq = self.send(&[43, 0, 1, 0])?; // GetInputFocus
            self.reply(seq).map(|_| ())
        }

        pub fn screenshot(&mut self) -> Result<image::DynamicImage, String> {
            let (w, h) = (self.width, self.height);
            let mut req = vec![73, 2];
            req.extend(5u16.to_le_bytes());
            req.extend(self.root.to_le_bytes());
            req.extend(0i16.to_le_bytes());
            req.extend(0i16.to_le_bytes());
            req.extend(w.to_le_bytes());
            req.extend(h.to_le_bytes());
            req.extend(u32::MAX.to_le_bytes());
            let seq = self.send(&req)?;
            let reply = self.reply(seq)?;
            let data = &reply[32..];
            let bytes_pp = (self.bpp as usize / 8).max(1);
            let stride = (w as usize * self.bpp as usize).div_ceil(32) * 4;
            let (rm, gm, bm) = self.masks;
            let chan = |p: u32, m: u32| -> u8 {
                if m == 0 {
                    return 0;
                }
                let v = (p & m) >> m.trailing_zeros();
                let max = m >> m.trailing_zeros();
                ((v as u64 * 255) / max.max(1) as u64) as u8
            };
            let mut img = image::RgbImage::new(w as u32, h as u32);
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let at = y * stride + x * bytes_pp;
                    if at + bytes_pp > data.len() {
                        break;
                    }
                    let mut p = 0u32;
                    for i in 0..bytes_pp.min(4) {
                        p |= (data[at + i] as u32) << (8 * i);
                    }
                    img.put_pixel(x as u32, y as u32, image::Rgb([chan(p, rm), chan(p, gm), chan(p, bm)]));
                }
            }
            Ok(image::DynamicImage::ImageRgb8(img))
        }

        pub fn pointer(&mut self) -> Result<(i32, i32), String> {
            let mut req = vec![38, 0, 2, 0];
            req.extend(self.root.to_le_bytes());
            let seq = self.send(&req)?;
            let r = self.reply(seq)?;
            Ok((le16(&r, 16) as i16 as i32, le16(&r, 18) as i16 as i32))
        }

        fn xtest(&mut self) -> Result<u8, String> {
            let name = b"XTEST";
            let mut req = vec![98, 0];
            req.extend(((8 + name.len() + pad(name.len())) as u16 / 4).to_le_bytes());
            req.extend((name.len() as u16).to_le_bytes());
            req.extend([0, 0]);
            req.extend(name);
            req.extend(vec![0; pad(name.len())]);
            let seq = self.send(&req)?;
            let r = self.reply(seq)?;
            if r[8] == 0 {
                return Err("the X server has no XTEST extension, so input cannot be sent".into());
            }
            Ok(r[9])
        }

        fn fake(&mut self, op: u8, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
            let mut req = vec![op, 2];
            req.extend(9u16.to_le_bytes());
            req.push(kind);
            req.push(detail);
            req.extend([0, 0]);
            req.extend(0u32.to_le_bytes());
            req.extend((if kind == 6 { self.root } else { 0 }).to_le_bytes());
            req.extend([0u8; 8]);
            req.extend(x.to_le_bytes());
            req.extend(y.to_le_bytes());
            req.extend([0u8; 8]);
            self.send(&req).map(|_| ())
        }

        /// keysym → (keycode, needs shift).
        fn keymap(&mut self) -> Result<Vec<(u8, Vec<u32>)>, String> {
            let count = self.max_keycode - self.min_keycode + 1;
            let seq = self.send(&[101, 0, 2, 0, self.min_keycode, count, 0, 0])?;
            let r = self.reply(seq)?;
            let per = r[1] as usize;
            let syms = &r[32..];
            Ok((0..count as usize)
                .map(|i| (self.min_keycode + i as u8, (0..per).map(|j| le32(syms, (i * per + j) * 4)).collect()))
                .collect())
        }

        pub fn perform(&mut self, act: &Act) -> Result<(), String> {
            let op = self.xtest()?;
            let clamp = |v: i32, max: u16| v.clamp(0, max as i32 - 1) as i16;
            let (w, h) = (self.width, self.height);
            let motion = |c: &mut Conn, x: i32, y: i32| c.fake(op, 6, 0, clamp(x, w), clamp(y, h));
            match act {
                Act::Move(x, y) => motion(self, *x, *y)?,
                Act::Click { x, y, button, double } => {
                    motion(self, *x, *y)?;
                    for _ in 0..if *double { 2 } else { 1 } {
                        self.fake(op, 4, *button, 0, 0)?;
                        self.fake(op, 5, *button, 0, 0)?;
                    }
                }
                Act::Drag(x, y, tx, ty) => {
                    motion(self, *x, *y)?;
                    self.fake(op, 4, 1, 0, 0)?;
                    self.sync()?;
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    let steps = 8;
                    for i in 1..=steps {
                        motion(self, x + (tx - x) * i / steps, y + (ty - y) * i / steps)?;
                    }
                    self.fake(op, 5, 1, 0, 0)?;
                }
                Act::Scroll { x, y, dir, amount } => {
                    motion(self, *x, *y)?;
                    let button = match *dir {
                        "up" => 4,
                        "down" => 5,
                        "left" => 6,
                        _ => 7,
                    };
                    for _ in 0..*amount {
                        self.fake(op, 4, button, 0, 0)?;
                        self.fake(op, 5, button, 0, 0)?;
                    }
                }
                Act::Type(text) => {
                    let map = self.keymap()?;
                    let shift = find(&map, 0xffe1).map(|(k, _)| k);
                    for c in text.chars() {
                        let sym = char_keysym(c);
                        let (code, shifted) = find(&map, sym).ok_or_else(|| format!("'{c}' is not on this keyboard layout; type it another way (e.g. paste through the clipboard)"))?;
                        if shifted {
                            self.fake(op, 2, shift.ok_or("no Shift key")?, 0, 0)?;
                        }
                        self.fake(op, 2, code, 0, 0)?;
                        self.fake(op, 3, code, 0, 0)?;
                        if shifted {
                            self.fake(op, 3, shift.unwrap(), 0, 0)?;
                        }
                    }
                }
                Act::Key(keys) => {
                    let map = self.keymap()?;
                    let mut codes = Vec::new();
                    for k in keys {
                        let sym = named_keysym(k).ok_or_else(|| format!("unknown key '{k}'"))?;
                        let (code, shifted) = find(&map, sym).ok_or_else(|| format!("key '{k}' is not on this keyboard"))?;
                        if shifted {
                            if let Some((s, _)) = find(&map, 0xffe1) {
                                codes.push(s);
                            }
                        }
                        codes.push(code);
                    }
                    for c in &codes {
                        self.fake(op, 2, *c, 0, 0)?;
                    }
                    for c in codes.iter().rev() {
                        self.fake(op, 3, *c, 0, 0)?;
                    }
                }
            }
            self.sync()
        }
    }

    fn find(map: &[(u8, Vec<u32>)], sym: u32) -> Option<(u8, bool)> {
        map.iter().find_map(|(code, syms)| syms.first().filter(|s| **s == sym).map(|_| (*code, false))).or_else(|| map.iter().find_map(|(code, syms)| syms.get(1).filter(|s| **s == sym).map(|_| (*code, true))))
    }

    fn char_keysym(c: char) -> u32 {
        match c {
            '\n' => 0xff0d,
            '\t' => 0xff09,
            c if (c as u32) < 0x100 => c as u32,
            c => 0x0100_0000 + c as u32,
        }
    }

    /// The X keysym name for a key name, for tools that take names.
    pub fn keysym_name(key: &str) -> Option<&'static str> {
        Some(match key.to_ascii_lowercase().as_str() {
            "return" | "enter" => "Return",
            "tab" => "Tab",
            "escape" | "esc" => "Escape",
            "backspace" => "BackSpace",
            "delete" | "del" => "Delete",
            "home" => "Home",
            "end" => "End",
            "up" => "Up",
            "down" => "Down",
            "left" => "Left",
            "right" => "Right",
            "pageup" | "page_up" => "Prior",
            "pagedown" | "page_down" => "Next",
            "space" => "space",
            _ => return None,
        })
    }

    fn named_keysym(key: &str) -> Option<u32> {
        let k = key.to_ascii_lowercase();
        Some(match k.as_str() {
            "return" | "enter" => 0xff0d,
            "tab" => 0xff09,
            "escape" | "esc" => 0xff1b,
            "backspace" => 0xff08,
            "delete" | "del" => 0xffff,
            "insert" => 0xff63,
            "home" => 0xff50,
            "left" => 0xff51,
            "up" => 0xff52,
            "right" => 0xff53,
            "down" => 0xff54,
            "pageup" | "page_up" | "prior" => 0xff55,
            "pagedown" | "page_down" | "next" => 0xff56,
            "end" => 0xff57,
            "space" => 0x20,
            "shift" => 0xffe1,
            "ctrl" | "control" => 0xffe3,
            "alt" => 0xffe9,
            "super" | "win" | "meta" | "cmd" => 0xffeb,
            f if f.starts_with('f') && f[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => 0xffbe + f[1..].parse::<u32>().unwrap() - 1,
            c if c.chars().count() == 1 => char_keysym(key.chars().next()?.to_ascii_lowercase()),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sendkeys_escapes_and_combos() {
        assert_eq!(sendkeys_text("a+b {x}\n"), "a{+}b {{}x{}}{ENTER}");
        assert_eq!(sendkeys_combo(&["ctrl".into(), "shift".into(), "t".into()]).unwrap(), "^+t");
        assert_eq!(sendkeys_combo(&["alt".into(), "F4".into()]).unwrap(), "%{F4}");
        assert!(sendkeys_combo(&["win".into(), "r".into()]).is_err());
        assert!(windows_script(&Act::Click { x: 5, y: 6, button: 1, double: true }).unwrap().matches("mouse_event(2,").count() == 2);
    }

    #[test]
    fn screenshot_and_cursor_are_free_other_actions_ask() {
        assert!(matches!(access(&json!({"action": "screenshot"})), Access::ReadOnly));
        assert!(matches!(access(&json!({"action": "click", "x": 1, "y": 2})), Access::Ask));
    }

    /// Against our own Xvfb (never the user's desktop): a screenshot comes
    /// back as an image of the screen's size, and XTEST moves the pointer
    /// to the scaled coordinates.
    #[tokio::test]
    async fn x11_screenshots_and_input_on_a_private_xvfb() {
        let Some(xvfb) = super::super::sandbox::which("Xvfb") else { return };
        let number = 90 + (std::process::id() % 400);
        let display = format!(":{number}");
        let mut server = std::process::Command::new(xvfb).args([display.as_str(), "-screen", "0", "2000x1000x24", "-nolisten", "tcp", "-noreset"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let socket = format!("/tmp/.X11-unix/X{number}");
        for _ in 0..100 {
            if std::path::Path::new(&socket).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(dir.path());
        ctx.session_id = "computer-xvfb".into();
        let base = json!({"backend": "x11", "display": display});
        let with = |extra: Value| {
            let mut v = base.clone();
            for (k, val) in extra.as_object().unwrap() {
                v[k] = val.clone();
            }
            v
        };
        let early = run(&ctx, &with(json!({"action": "click", "x": 1, "y": 1}))).await;
        assert!(early.is_error && early.output.contains("screenshot first"), "{}", early.output);
        let shot = run(&ctx, &with(json!({"action": "screenshot"}))).await;
        assert!(!shot.is_error, "{}", shot.output);
        match &shot.image {
            Some(crate::provider::Block::Image { width, height, .. }) => assert_eq!((*width, *height), (1568, 784)),
            _ => panic!("{}", shot.output),
        }
        assert!(shot.output.contains("screen 2000x1000, shown at 1568x784"), "{}", shot.output);
        let moved = run(&ctx, &with(json!({"action": "move", "x": 784, "y": 392, "screenshot_after": false}))).await;
        assert!(!moved.is_error, "{}", moved.output);
        let mut conn = x11::Conn::open(&display).unwrap();
        assert_eq!(conn.pointer().unwrap(), (1000, 500), "scaled back to screen pixels");
        let typed = run(&ctx, &with(json!({"action": "type", "text": "Hi there!", "screenshot_after": false}))).await;
        assert!(!typed.is_error, "{}", typed.output);
        let key = run(&ctx, &with(json!({"action": "key", "keys": "ctrl+shift+Return"}))).await;
        assert!(!key.is_error && key.image.is_some(), "{}", key.output);
        let cursor = run(&ctx, &with(json!({"action": "cursor"}))).await;
        assert!(cursor.output.contains("Cursor at 784, 392"), "{}", cursor.output);
        let _ = server.kill();
        let _ = server.wait();
    }

    #[tokio::test]
    async fn without_a_desktop_the_tool_says_what_else_there_is() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let out = crate::tools::execute_tool(&ctx, "Computer", &json!({"action": "screenshot"})).await;
        assert!(out.is_error && out.output.contains("needs a desktop"), "{}", out.output);
    }
}
