//! Windows, by its own interfaces: Win32 for windows, pictures, mouse and
//! keyboard, UI Automation for what is in the windows.

pub(crate) mod alone;
mod beside;
mod cursor;
mod eyes;
mod heard;
mod joined;
mod menus;
mod reads;

use crate::sweep::{Sweep, SOON};
use crate::view::squash;
use crate::{Act, Button, Can, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result, Screen, Sent, Step, Stirred, Tree, Window, WindowDo};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::core::{Interface, BOOL, BSTR, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, SRCCOPY,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Console::GetConsoleWindow;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4, VT_R8};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, SHGetKnownFolderItem, ShellExecuteExW, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING};
use windows::Win32::UI::WindowsAndMessaging::*;

windows::core::link!("user32.dll" "system" fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> BOOL);

/// How long one question to another program may take.
const ANSWER: u32 = 3_000;
/// The same while somebody waits for a look at a window.
const QUICK: u32 = 500;

/// Marks what Meccha sends, for whoever watches the input.
const MARK: usize = 0x6d65_6363;

struct Program {
    name: String,
    file: String,
    raised: bool,
}

/// A text, as UI Automation compares it.
fn words_in(text: &str) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_BSTR;
        inner.Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(text));
    }
    v
}

pub struct Windows {
    uia: IUIAutomation,
    /// The same, where it lets itself be told how long to wait.
    two: Option<IUIAutomation2>,
    /// Everything of a control.
    one: IUIAutomationCacheRequest,
    /// The controls handed out, by id.
    els: HashMap<String, IUIAutomationElement>,
    /// The windows as far as they were read; the one that is read now, and
    /// the small windows in it.
    sweeps: HashMap<u64, Sweep<reads::At>>,
    reading: HWND,
    stands: reads::Stands,
    stood: Instant,
    loose: HashMap<isize, (Instant, reads::Loose)>,
    /// How long it waits for an answer now.
    waits: std::cell::Cell<u32>,
    chains: HashMap<String, reads::Chain>,
    bare: HashSet<String>,
    short: bool,
    programs: HashMap<u32, Program>,
    own: Vec<u32>,
    raised: bool,
    held: Vec<Step>,
    /// The keys among it, and those let go of last.
    mine: std::cell::RefCell<crate::keys::Mine>,
    /// Who lets go of it if Meccha is killed, once something was held.
    keeper: Option<Option<crate::keeper::Keeper>>,
    handed: beside::Handed,
    cursor: Option<cursor::Cursor>,
    /// Browser windows that have been asked for their page before.
    woken: HashMap<u64, u8>,
    /// The entries of menus handed out: what leads there, by id.
    entries: HashMap<String, String>,
    /// It is asked what is new: how the windows stood then, and when that was.
    watches: Option<(u64, Instant)>,
    /// The screen it looked at last.
    last: eyes::Last,
    /// What was left out of the windows, though it can be seen.
    hints: Vec<Window>,
    /// On a screen of the agent's own: the windows that have come up, and
    /// where its pointer is.
    met: HashSet<usize>,
    at: (i32, i32),
}

fn bad(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{what}: {}", e.message().trim())
}

fn hwnd(id: u64) -> HWND {
    HWND(id as usize as *mut c_void)
}

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

fn wide(buf: &[u16]) -> String {
    String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())])
}

const PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_RuntimeIdPropertyId,
    UIA_NativeWindowHandlePropertyId,
    UIA_BoundingRectanglePropertyId,
    UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
    UIA_AutomationIdPropertyId,
    UIA_HelpTextPropertyId,
    UIA_AcceleratorKeyPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_ValueValuePropertyId,
    UIA_ValueIsReadOnlyPropertyId,
    UIA_RangeValueValuePropertyId,
    UIA_RangeValueMinimumPropertyId,
    UIA_RangeValueMaximumPropertyId,
    UIA_ToggleToggleStatePropertyId,
    UIA_SelectionItemIsSelectedPropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsScrollItemPatternAvailablePropertyId,
    UIA_IsGridItemPatternAvailablePropertyId,
    UIA_IsTextPatternAvailablePropertyId,
];

/// What a property holds, if the control has it.
fn got(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<VARIANT> {
    unsafe { el.GetCachedPropertyValueEx(id, true) }.ok()
}

fn text(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<String> {
    let v = got(el, id)?;
    unsafe {
        let v = &v.Anonymous.Anonymous;
        (v.vt == VT_BSTR).then(|| (*v.Anonymous.bstrVal).to_string())
    }
}

fn int(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<i32> {
    let v = got(el, id)?;
    unsafe {
        let v = &v.Anonymous.Anonymous;
        (v.vt == VT_I4).then(|| v.Anonymous.lVal)
    }
}

fn flag(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<bool> {
    let v = got(el, id)?;
    unsafe {
        let v = &v.Anonymous.Anonymous;
        (v.vt == VT_BOOL).then(|| v.Anonymous.boolVal.0 != 0)
    }
}

fn real(el: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> Option<f64> {
    let v = got(el, id)?;
    unsafe {
        let v = &v.Anonymous.Anonymous;
        (v.vt == VT_R8).then(|| v.Anonymous.dblVal)
    }
}

/// The numbers that name a control for as long as it lives.
fn runtime_id(el: &IUIAutomationElement) -> Option<String> {
    let v = got(el, UIA_RuntimeIdPropertyId)?;
    unsafe {
        let v = &v.Anonymous.Anonymous;
        if v.vt.0 != VT_I4.0 | VT_ARRAY.0 {
            return None;
        }
        let a = v.Anonymous.parray.as_ref()?;
        if a.pvData.is_null() || a.cDims != 1 || a.cbElements != 4 {
            return None;
        }
        let ids = std::slice::from_raw_parts(a.pvData as *const i32, a.rgsabound[0].cElements as usize);
        Some(ids.iter().map(i32::to_string).collect::<Vec<_>>().join("."))
    }
}

fn role(kind: i32) -> &'static str {
    match kind - 50_000 {
        0 => "button",
        1 => "calendar",
        2 => "checkbox",
        3 => "combo box",
        4 => "text box",
        5 => "link",
        6 => "image",
        7 => "list item",
        8 => "list",
        9 => "menu",
        10 => "menu bar",
        11 => "menu item",
        12 => "progress bar",
        13 => "radio button",
        14 => "scroll bar",
        15 => "slider",
        16 => "spinner",
        17 => "status bar",
        18 => "tab list",
        19 => "tab",
        20 => "text",
        21 | 40 => "tool bar",
        22 => "tooltip",
        23 => "tree",
        24 => "tree item",
        26 => "group",
        27 => "thumb",
        28 | 36 => "table",
        29 => "row",
        30 => "document",
        31 => "split button",
        32 => "window",
        33 => "pane",
        34 => "header",
        35 => "column header",
        37 => "title bar",
        38 => "separator",
        _ => "custom",
    }
}

/// A control as the cache holds it.
fn node(el: &IUIAutomationElement, id: String, depth: usize) -> Node {
    let kind = int(el, UIA_ControlTypePropertyId).or_else(|| unsafe { el.CachedControlType() }.ok().map(|k| k.0)).unwrap_or(0);
    let mut n = Node { id, depth, role: role(kind).into(), ..Node::default() };
    unsafe {
        n.name = el.CachedName().map(|s| s.to_string()).unwrap_or_default();
        n.rect = el.CachedBoundingRectangle().map(rect).unwrap_or_default();
        n.focused = el.CachedHasKeyboardFocus().is_ok_and(|b| b.as_bool());
        n.disabled = el.CachedIsEnabled().is_ok_and(|b| !b.as_bool());
        n.secret = el.CachedIsPassword().is_ok_and(|b| b.as_bool());
        n.away = el.CachedIsOffscreen().is_ok_and(|b| b.as_bool());
    }
    // Some programs give the number of the window here, or nothing: it says
    // nothing about the control.
    let number = unsafe { el.CachedNativeWindowHandle() }.map(|w| (w.0 as isize).to_string()).unwrap_or_default();
    n.own = text(el, UIA_AutomationIdPropertyId).filter(|own| *own != number).unwrap_or_default();
    n.help = text(el, UIA_HelpTextPropertyId).unwrap_or_default();
    n.keys = text(el, UIA_AcceleratorKeyPropertyId).unwrap_or_default();
    let fixed = flag(el, UIA_ValueIsReadOnlyPropertyId);
    let value = text(el, UIA_ValueValuePropertyId);
    if value.is_some() || fixed.is_some() {
        n.fixed = fixed == Some(true);
        if !n.fixed {
            n.can.push(Can::Set);
        }
        // A secret never leaves the program it is in.
        n.value = value.map(|v| if n.secret && !v.is_empty() { "*".into() } else { v });
    }
    if let Some(v) = real(el, UIA_RangeValueValuePropertyId) {
        if n.value.as_deref().unwrap_or("").is_empty() {
            n.value = Some(if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.3}") });
        }
        n.range = real(el, UIA_RangeValueMinimumPropertyId).zip(real(el, UIA_RangeValueMaximumPropertyId));
        if matches!(n.role.as_str(), "slider" | "spinner") && !n.can.contains(&Can::Set) {
            n.can.push(Can::Set);
        }
        n.number = Some(v).filter(|_| matches!(n.role.as_str(), "slider" | "spinner"));
    }
    if flag(el, UIA_IsInvokePatternAvailablePropertyId) == Some(true) {
        n.can.push(Can::Press);
    }
    if let Some(t) = int(el, UIA_ToggleToggleStatePropertyId) {
        n.can.push(Can::Toggle);
        n.checked = Some(t == ToggleState_On.0);
        n.mixed = t == ToggleState_Indeterminate.0;
        if n.role == "button" {
            n.role = "toggle button".into();
        }
    }
    if let Some(s) = flag(el, UIA_SelectionItemIsSelectedPropertyId) {
        n.can.push(Can::Select);
        if n.role == "radio button" {
            n.checked = Some(s);
        } else {
            n.selected = Some(s);
        }
    }
    if let Some(x) = int(el, UIA_ExpandCollapseExpandCollapseStatePropertyId).filter(|x| *x != ExpandCollapseState_LeafNode.0) {
        n.can.push(Can::Open);
        n.open = Some(x != ExpandCollapseState_Collapsed.0);
    }
    if flag(el, UIA_IsScrollItemPatternAvailablePropertyId) == Some(true) {
        n.can.push(Can::Show);
    }
    if n.role == "row" && flag(el, UIA_IsGridItemPatternAvailablePropertyId) == Some(true) {
        n.role = "cell".into();
    }
    n
}

/// Whether an element belongs to another window than `root` with its menus
/// and lists. Below an open drop-down list the system names the whole
/// desktop, and in it this window once more.
fn foreign(el: &IUIAutomationElement, root: HWND) -> bool {
    unsafe {
        let Ok(w) = el.CachedNativeWindowHandle() else { return false };
        if w.is_invalid() || w == root || GetAncestor(w, GA_ROOT) == root || GetAncestor(w, GA_ROOTOWNER) == GetAncestor(root, GA_ROOTOWNER) {
            return false;
        }
        !(pid(w) == pid(root) && matches!(class(w).as_str(), "ComboLBox" | "#32768"))
    }
}

fn pid(w: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    pid
}

/// The words of a document that gives them only as text.
fn words(el: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let p: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        Some(p.DocumentRange().ok()?.GetText(100_001).ok()?.to_string())
    }
}

impl Windows {
    /// Tell the one who outlives Meccha what is held down now: a key before
    /// it is pressed, and after it is let go.
    fn owe(&mut self) {
        // That screen goes with Meccha.
        if alone::is() {
            return;
        }
        // What is held in one window; one control has all of it.
        let (window, at, all) = self.owes();
        let all = if self.held.is_empty() { all } else { self.held.clone() };
        let window = if self.held.is_empty() { window } else { 0 };
        if !all.is_empty() {
            self.keeper.get_or_insert_with(crate::keeper::Keeper::start);
        }
        if let Some(Some(keeper)) = &mut self.keeper {
            keeper.holds(window, at, &all);
        }
    }

    pub fn open() -> Result<Windows> {
        unsafe {
            // Coordinates are real pixels on every monitor, for this thread
            // alone: the rest of the program is as it was.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)).map_err(bad("UI Automation does not start"))?;
            let two = uia.cast::<IUIAutomation2>().ok();
            if let Some(two) = &two {
                let _ = two.SetAutoSetFocus(false);
                let _ = two.SetConnectionTimeout(ANSWER);
                let _ = two.SetTransactionTimeout(ANSWER);
            }
            let request = || -> windows::core::Result<IUIAutomationCacheRequest> {
                let r = uia.CreateCacheRequest()?;
                for p in PROPERTIES {
                    r.AddProperty(*p)?;
                }
                r.SetTreeScope(TreeScope_Element)?;
                r.SetTreeFilter(&uia.ControlViewCondition()?)?;
                r.SetAutomationElementMode(AutomationElementMode_Full)?;
                Ok(r)
            };
            let one = request().map_err(bad("UI Automation"))?;
            Ok(Windows { uia, two, one, els: HashMap::new(), sweeps: HashMap::new(), reading: HWND::default(), stands: Default::default(), stood: Instant::now(), loose: HashMap::new(), waits: Default::default(), chains: HashMap::new(), bare: HashSet::new(), short: false, programs: HashMap::new(), own: if alone::is() { vec![std::process::id()] } else { own() }, raised: raised(None), held: Vec::new(), mine: Default::default(), keeper: None, handed: beside::Handed::new(), cursor: None, entries: HashMap::new(), woken: HashMap::new(), watches: None, last: Default::default(), hints: Vec::new(), met: HashSet::new(), at: (0, 0) })
        }
    }

    /// How long one question may take from here on.
    fn patient(&self, ms: u32) {
        if self.waits.replace(ms) == ms {
            return;
        }
        if let Some(two) = &self.two {
            unsafe {
                let _ = two.SetTransactionTimeout(ms);
                let _ = two.SetConnectionTimeout(ms);
            }
        }
    }

    fn program(&mut self, w: HWND) -> (u32, String, String, bool) {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
        let me = self.raised;
        let known = |pid: u32, all: &mut HashMap<u32, Program>| {
            let p = all.entry(pid).or_insert_with(|| {
                let path = path_of(pid).unwrap_or_default();
                let file = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let name = described(&path).filter(|d| !d.trim().is_empty() && d.chars().count() < 60).unwrap_or_else(|| file.clone());
                Program { name: squash(&name), file, raised: !me && raised(Some(pid)) }
            });
            (p.name.clone(), p.file.clone(), p.raised)
        };
        let (name, file, raised) = known(pid, &mut self.programs);
        if file.eq_ignore_ascii_case("ApplicationFrameHost") {
            // A window of the Store's: the program itself is one level down.
            let mut inner = (pid, 0u32);
            unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
                let out = unsafe { &mut *(out.0 as *mut (u32, u32)) };
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
                if pid != out.0 && pid != 0 {
                    out.1 = pid;
                    return BOOL(0);
                }
                BOOL(1)
            }
            let _ = unsafe { EnumChildWindows(Some(w), Some(each), LPARAM(&mut inner as *mut _ as isize)) };
            if inner.1 != 0 {
                let (n, f, r) = known(inner.1, &mut self.programs);
                // Their files carry no name for people; the title does.
                let title = title(w);
                let n = if n == f && !title.is_empty() { title.rsplit(" - ").next().unwrap_or(&title).to_string() } else { n };
                return (inner.1, n, f, r);
            }
        }
        (pid, name, file, raised)
    }

    /// The part of a window it is hit in, as large as it looks.
    fn frame(w: HWND) -> Rect {
        let mut r = RECT::default();
        unsafe {
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut c_void, std::mem::size_of::<RECT>() as u32).is_err() || r.right <= r.left {
                let _ = GetWindowRect(w, &mut r);
            }
        }
        rect(r)
    }

    fn send(&mut self, inputs: &[INPUT]) -> Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        let kept = self.note(inputs);
        let inputs = kept.as_slice();
        if inputs.is_empty() {
            return Ok(());
        }
        let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if n as usize == inputs.len() { Ok(()) } else { Err("Windows did not let the input through: the window in front may run as administrator, or the screen is locked".into()) }
    }

    /// Which keys are Meccha's own from now on. Without those that would let
    /// go of a key which the person holds too: it comes up when they let go.
    fn note(&self, inputs: &[INPUT]) -> Vec<INPUT> {
        let mut mine = self.mine.borrow_mut();
        let mut kept = Vec::with_capacity(inputs.len());
        for i in inputs {
            kept.push(*i);
            if i.r#type != INPUT_KEYBOARD {
                continue;
            }
            // SAFETY: it is one of a keyboard.
            let k = unsafe { i.Anonymous.ki };
            // The left one where a code stands for either.
            let code = match k.wVk.0 {
                0 => continue,
                0x10 => 0xa0,
                0x11 => 0xa2,
                0x12 => 0xa4,
                code => code,
            };
            let mut theirs = false;
            // AltGr brings Ctrl along, on some layouts.
            for code in [Some(code), (code == 0xa5).then_some(0xa2)].into_iter().flatten() {
                if !k.dwFlags.contains(KEYEVENTF_KEYUP) {
                    mine.down(code);
                    heard::BOTH.holds(code as u8);
                    continue;
                }
                mine.up(code);
                theirs |= heard::BOTH.lets(code as u8);
            }
            if theirs {
                kept.pop();
            }
        }
        kept
    }

    fn mouse(&self, x: i32, y: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: x, dy: y, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: MARK } } }
    }

    fn keys(&self, key: &str, up: bool) -> Result<Vec<INPUT>> {
        let layout = unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) };
        let one = |vk: u16, extended: bool| {
            let scan = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, Some(layout)) } as u16;
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if up {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: MARK } } }
        };
        if let Some((vk, extended)) = virtual_key(key) {
            return Ok(vec![one(vk, extended)]);
        }
        let c = key.chars().next().filter(|_| key.chars().count() == 1).ok_or_else(|| format!("Windows has no key \"{key}\""))?;
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        let found = if units.len() == 1 { unsafe { VkKeyScanExW(units[0], layout) } } else { -1 };
        if found != -1 {
            let (vk, with) = (found as u16 & 0xff, (found as u16) >> 8);
            let mut out = Vec::new();
            // `?` is Shift and a key; what else it needs comes along.
            for (bit, m) in [(1, VK_SHIFT), (2, VK_CONTROL), (4, VK_MENU)] {
                if with & bit != 0 {
                    out.push(one(m.0, false));
                }
            }
            out.push(one(vk, false));
            if up {
                out.reverse();
            }
            return Ok(out);
        }
        if c.is_ascii_alphanumeric() {
            // A layout without Latin letters: the key where they usually are.
            return Ok(vec![one(c.to_ascii_uppercase() as u16, false)]);
        }
        Ok(units.iter().map(|u| unicode(*u, up)).collect())
    }
}

fn unicode(unit: u16, up: bool) -> INPUT {
    let flags = if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: unit, dwFlags: flags, time: 0, dwExtraInfo: MARK } } }
}

/// The code of a named key, and whether it is one of those that came later.
fn virtual_key(key: &str) -> Option<(u16, bool)> {
    Some(match key {
        "ctrl" => (0xa2, false),
        "rightctrl" => (0xa3, true),
        "shift" => (0xa0, false),
        "rightshift" => (0xa1, false),
        "alt" => (0xa4, false),
        "altgr" => (0xa5, true),
        "win" => (0x5b, true),
        "enter" => (0x0d, false),
        "tab" => (0x09, false),
        "esc" => (0x1b, false),
        "backspace" => (0x08, false),
        "delete" => (0x2e, true),
        "insert" => (0x2d, true),
        "home" => (0x24, true),
        "end" => (0x23, true),
        "pageup" => (0x21, true),
        "pagedown" => (0x22, true),
        "up" => (0x26, true),
        "down" => (0x28, true),
        "left" => (0x25, true),
        "right" => (0x27, true),
        "space" => (0x20, false),
        "capslock" => (0x14, false),
        "numlock" => (0x90, true),
        "scrolllock" => (0x91, false),
        "printscreen" => (0x2c, true),
        "pause" => (0x13, false),
        "menu" => (0x5d, true),
        "volumeup" => (0xaf, true),
        "volumedown" => (0xae, true),
        "mute" => (0xad, true),
        "playpause" => (0xb3, true),
        "nexttrack" => (0xb0, true),
        "prevtrack" => (0xb1, true),
        k => {
            if let Some(n) = k.strip_prefix("num").and_then(|n| n.parse::<u16>().ok()) {
                (0x60 + n.min(9), false)
            } else if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=24).contains(n)) {
                (0x6f + n, false)
            } else {
                return None;
            }
        }
    })
}

fn title(w: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// How the windows stand: another number when one came, went, moved or was
/// renamed. Quick: nothing is asked of their programs.
fn stand() -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        let out = unsafe { &mut *(out.0 as *mut std::collections::hash_map::DefaultHasher) };
        if unsafe { IsWindowVisible(w) }.as_bool() {
            let (mut cloaked, mut r) = (0u32, RECT::default());
            unsafe {
                let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4);
                let _ = GetWindowRect(w, &mut r);
            }
            if cloaked == 0 {
                (w.0 as usize, r.left, r.top, r.right, r.bottom, title(w)).hash(out);
            }
        }
        BOOL(1)
    }
    let mut out = std::collections::hash_map::DefaultHasher::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut out as *mut _ as isize));
        (GetForegroundWindow().0 as usize).hash(&mut out);
    }
    out.finish()
}

fn class(w: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(w, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// A handle that is closed when it is no longer used.
struct Held(HANDLE);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn path_of(pid: u32) -> Option<String> {
    unsafe {
        let p = Held(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).ok()?;
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// What a program calls itself in its file.
fn described(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let path = HSTRING::from(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let ask = |what: &str| -> Option<(*const c_void, u32)> {
            let (mut at, mut len) = (std::ptr::null_mut(), 0);
            (VerQueryValueW(data.as_ptr() as *const c_void, &HSTRING::from(what), &mut at, &mut len).as_bool() && !at.is_null() && len > 0).then_some((at as *const c_void, len))
        };
        let (lang, _) = ask("\\VarFileInfo\\Translation")?;
        let lang = std::slice::from_raw_parts(lang as *const u16, 2);
        let (at, len) = ask(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", lang[0], lang[1]))?;
        Some(wide(std::slice::from_raw_parts(at as *const u16, len as usize)))
    }
}

/// Whether a process has administrator rights; for one that may not be asked,
/// it has.
fn raised(pid: Option<u32>) -> bool {
    unsafe {
        let p = match pid {
            Some(pid) => match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => Some(Held(h)),
                Err(_) => return pid > 4,
            },
            None => None,
        };
        let mut token = HANDLE::default();
        if OpenProcessToken(p.as_ref().map_or_else(|| GetCurrentProcess(), |p| p.0), TOKEN_QUERY, &mut token).is_err() {
            return pid.is_some();
        }
        let token = Held(token);
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0;
        GetTokenInformation(token.0, TokenElevation, Some(&mut e as *mut _ as *mut c_void), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n).is_ok() && e.TokenIsElevated != 0
    }
}

fn began(pid: u32) -> Option<u64> {
    unsafe {
        let p = Held(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut t = [FILETIME::default(); 4];
        let [a, b, c, d] = &mut t;
        GetProcessTimes(p.0, a, b, c, d).ok()?;
        Some((t[0].dwHighDateTime as u64) << 32 | t[0].dwLowDateTime as u64)
    }
}

/// Every process with its parent and its file.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut out = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let snap = Held(snap);
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap.0, &mut e).is_ok();
        while more {
            out.insert(e.th32ProcessID, (e.th32ParentProcessID, wide(&e.szExeFile).to_lowercase()));
            more = Process32NextW(snap.0, &mut e).is_ok();
        }
    }
    out
}

/// The processes this one runs in: its shell, its terminal. Up to the
/// desktop, which starts everything.
fn own() -> Vec<u32> {
    let all = processes();
    let up = |from: u32, out: &mut Vec<u32>| {
        let mut pid = from;
        while let Some((parent, file)) = all.get(&pid) {
            if out.contains(&pid) || matches!(file.as_str(), "explorer.exe" | "services.exe" | "svchost.exe" | "wininit.exe" | "winlogon.exe" | "userinit.exe" | "csrss.exe" | "sihost.exe") {
                break;
            }
            out.push(pid);
            // A number that was given to another program since.
            if began(*parent).zip(began(pid)).is_some_and(|(p, c)| p > c) {
                break;
            }
            pid = *parent;
        }
    };
    let mut out = Vec::new();
    up(std::process::id(), &mut out);
    // A console belongs to the terminal that shows it, which need not be
    // among those that started it.
    let console = unsafe { GetConsoleWindow() };
    if !console.is_invalid() {
        for w in [console, unsafe { GetAncestor(console, GA_ROOTOWNER) }] {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
            if pid != 0 && !out.contains(&pid) {
                out.push(pid);
            }
        }
    }
    // As the helper of a Meccha inside WSL: the terminals WSL runs in.
    if std::env::var_os("MECCHA_DESK_FOR_WSL").is_some() {
        for (pid, _) in all.iter().filter(|(_, (_, file))| file == "wsl.exe") {
            up(*pid, &mut out);
        }
    }
    out
}

/// A bitmap in memory to draw into, and its pixels.
struct Canvas {
    dc: HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(like: HDC, w: i32, h: i32) -> Result<Canvas> {
        unsafe {
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(like), &info, DIB_RGB_COLORS, &mut bits, None, 0).map_err(bad("no room for a picture"))?;
            let dc = CreateCompatibleDC(Some(like));
            let old = SelectObject(dc, bitmap.into());
            Ok(Canvas { dc, bitmap, old, bits, w, h })
        }
    }

    fn picture(&self) -> Picture {
        let stride = self.w as usize * 4;
        let data = unsafe { std::slice::from_raw_parts(self.bits as *const u8, stride * self.h as usize) };
        Picture::from_bgra(self.w as u32, self.h as u32, stride, data)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn shell_open(file: &str, args: &str) -> windows::core::Result<()> {
    let (file, args) = (HSTRING::from(file), HSTRING::from(args));
    let home = HSTRING::from(std::env::var("USERPROFILE").unwrap_or_default());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: if args.is_empty() { PCWSTR::null() } else { PCWSTR(args.as_ptr()) },
        lpDirectory: if home.is_empty() { PCWSTR::null() } else { PCWSTR(home.as_ptr()) },
        // The person keeps the keyboard.
        nShow: SW_SHOWNOACTIVATE.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
}

/// Every program of the start menu: what it is called, and what starts it.
pub(crate) fn installed() -> windows::core::Result<Vec<(String, String)>> {
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let named = |item: &IShellItem, how| -> Option<String> {
            let p = item.GetDisplayName(how).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const c_void));
            s
        };
        let mut out = Vec::new();
        loop {
            let mut one = [None];
            let mut n = 0;
            if items.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            if let Some(item) = one[0].take() {
                if let (Some(name), Some(id)) = (named(&item, SIGDN_NORMALDISPLAY), named(&item, SIGDN_PARENTRELATIVEPARSING)) {
                    out.push((name, id));
                }
            }
        }
        Ok(out)
    }
}

/// A command line of these arguments, as programs take it apart again.
pub(crate) fn command_line(args: &[String]) -> String {
    let quote = |a: &String| {
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            return a.clone();
        }
        let mut out = String::from("\"");
        let mut slashes = 0;
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(slashes + 1));
                    slashes = 0;
                }
                _ => slashes = 0,
            }
            out.push(c);
        }
        out.push_str(&"\\".repeat(slashes));
        out.push('"');
        out
    };
    args.iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// The clipboard, open for as long as this lives.
struct Board;

impl Board {
    fn open() -> Result<Board> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Board);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err("another program keeps the clipboard to itself".into())
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

/// Whatever ends the work here: nothing stays held.
impl Drop for Windows {
    fn drop(&mut self) {
        self.release();
    }
}

impl Desk for Windows {
    fn kind(&self) -> &'static str {
        "Windows"
    }

    fn screens(&mut self) -> Result<Vec<Screen>> {
        unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
            let out = unsafe { &mut *(out.0 as *mut Vec<Screen>) };
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
                let (mut x, mut y) = (96, 96);
                let _ = unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
                out.push(Screen { name: wide(&info.szDevice), rect: rect(info.monitorInfo.rcMonitor), scale: x as f64 / 96.0, main: info.monitorInfo.dwFlags & 1 == 1 });
            }
            BOOL(1)
        }
        let mut out: Vec<Screen> = Vec::new();
        let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut _ as isize)) };
        out.sort_by_key(|s| (!s.main, s.rect.x, s.rect.y));
        if out.is_empty() { Err("Windows shows no screen here: no one is signed in at the desktop".into()) } else { Ok(out) }
    }

    fn windows(&mut self) -> Result<Vec<Window>> {
        unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
            unsafe { &mut *(out.0 as *mut Vec<HWND>) }.push(w);
            BOOL(1)
        }
        let mut all: Vec<HWND> = Vec::new();
        let listed = unsafe { EnumWindows(Some(each), LPARAM(&mut all as *mut _ as isize)) };
        // Where none is, that is told as a failure.
        if !alone::is() {
            listed.map_err(bad("the windows cannot be listed"))?;
        }
        if alone::is() {
            self.new_ones(&all);
        }
        let front = beside::front();
        let mut out = Vec::new();
        self.hints.clear();
        for w in all {
            if !unsafe { IsWindowVisible(w) }.as_bool() {
                continue;
            }
            let mut cloaked = 0u32;
            let _ = unsafe { DwmGetWindowAttribute(w, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut c_void, 4) };
            if cloaked != 0 && !alone::is() {
                continue;
            }
            let class = class(w);
            let shell = matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd");
            let minimised = unsafe { IsIconic(w) }.as_bool();
            let rect = Self::frame(w);
            if rect.empty() && !minimised || matches!(class.as_str(), "tooltips_class32" | "IME" | "MSCTFIME UI" | "SysShadow") {
                if class == "tooltips_class32" && !rect.empty() {
                    let (pid, program, file, _) = self.program(w);
                    self.hints.push(Window { id: w.0 as usize as u64, title: title(w), program, file, pid, rect, popup: true, ..Window::default() });
                }
                continue;
            }
            let more = WINDOW_EX_STYLE(unsafe { GetWindowLongW(w, GWL_EXSTYLE) } as u32);
            let blocked = WINDOW_STYLE(unsafe { GetWindowLongW(w, GWL_STYLE) } as u32).contains(WS_DISABLED);
            // Clicks go through it: a mere overlay.
            if more.contains(WS_EX_TRANSPARENT) && !shell && class != "#32768" {
                continue;
            }
            let mut title = title(w);
            let listed = more.contains(WS_EX_APPWINDOW) || !more.contains(WS_EX_TOOLWINDOW) && !more.contains(WS_EX_NOACTIVATE);
            let popup = !shell && w != front && (class == "#32768" || class == "ComboLBox" || title.is_empty() && !listed) || class == "#32768";
            if title.is_empty() && !listed && !popup && !shell && w != front {
                continue;
            }
            if shell {
                title = if class.starts_with("Shell") { "Taskbar".into() } else { "Desktop".into() };
            }
            let (pid, program, file, raised) = self.program(w);
            let maximised = unsafe { IsZoomed(w) }.as_bool();
            let mut shut = 0u32;
            let _ = unsafe { GetWindowDisplayAffinity(w, &mut shut) };
            out.push(Window { id: w.0 as usize as u64, title, program, file, pid, rect, minimised, maximised, front: w == front, blocked, popup, shell, raised, sealed: shut != 0 });
        }
        Ok(out)
    }

    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        let w = hwnd(window);
        // Then it is not asked, and what Windows knows of it is told.
        let hung = unsafe { IsHungAppWindow(w) }.as_bool() || !reads::answers(w, 60);
        if self.els.len() > 60_000 || self.sweeps.len() > 12 {
            self.els.clear();
            self.sweeps.clear();
            self.loose.clear();
            self.chains.clear();
            self.bare.clear();
        }
        let browser = class(w).starts_with("Chrome_WidgetWin") && self.woken.get(&window).is_none_or(|n| *n < 4);
        let mut sweep = self.sweeps.remove(&window).unwrap_or_else(|| Sweep::new(reads::name_of(w.0 as isize), reads::At::Window(w.0 as isize)));
        let first = Instant::now();
        loop {
            (self.reading, self.stands, self.stood) = (w, reads::stands(w), Instant::now());
            self.patient(QUICK);
            let began = Instant::now();
            let is = sweep.look(self, Self::frame(w), if hung { began } else { began + SOON });
            let looked = began.elapsed();
            self.patient(ANSWER);
            if !is {
                return Err(if unsafe { IsWindow(Some(w)) }.as_bool() { "this program does not say what is in the window just now: look with screenshot, or try again in a moment" } else { "that window is closed" }.into());
            }
            let mut out = sweep.tree(self, most);
            if hung && out.nodes.len() < 2 {
                return Err("this program does not answer just now: wait, or close it".into());
            }
            // Where all of it is by now, at one moment.
            if began.elapsed() > Duration::from_millis(30) {
                let (now, frame) = (reads::stands(w), Self::frame(w));
                for n in &mut out.nodes {
                    if let Some(r) = now.place(&n.id) {
                        n.rect = r;
                        n.away |= r.meet(&frame).empty();
                    }
                }
            }
            if began.elapsed() > SOON && std::env::var_os("MECCHA_DESK_TEST").is_some() {
                eprintln!("    tree: {} ms before it, look {} ms, all {} ms, {} controls, busy: {hung}", (began - self.stood).as_millis(), looked.as_millis(), began.elapsed().as_millis(), out.nodes.len());
            }
            // A browser makes its page readable only when it is first asked.
            let page = out.nodes.windows(2).any(|p| p[0].role == "document" && p[1].depth > p[0].depth);
            let told = !browser || page && (out.nodes.len() + out.rest > 25 || first.elapsed() > Duration::from_millis(300));
            if told || hung || first.elapsed() > Duration::from_millis(500) {
                out.cut |= !told;
                if browser {
                    // One that never does is not waited for at every look.
                    *self.woken.entry(window).or_default() += if told { 4 } else { 1 };
                }
                self.sweeps.insert(window, sweep);
                self.menus(w, &mut out);
                return Ok(out);
            }
            std::thread::sleep(Duration::from_millis(180));
        }
    }

    fn more(&mut self, window: u64, most: Duration) -> Result<usize> {
        let end = Instant::now() + most;
        let w = hwnd(window);
        if unsafe { IsHungAppWindow(w) }.as_bool() {
            return Err("this program does not answer just now".into());
        }
        let Some(mut sweep) = self.sweeps.remove(&window) else { return Ok(0) };
        // A busy one is not given more to do.
        if !reads::answers(w, 30) {
            let left = sweep.left();
            self.sweeps.insert(window, sweep);
            return Ok(left);
        }
        // Many at once: where they are is not asked every few milliseconds.
        if self.reading != w || self.stood.elapsed() > Duration::from_millis(500) {
            (self.reading, self.stands, self.stood) = (w, reads::stands(w), Instant::now());
        }
        self.patient(QUICK);
        let left = sweep.more(self, end);
        self.patient(ANSWER);
        self.sweeps.insert(window, sweep);
        Ok(left)
    }

    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        if id.starts_with(menus::MARK) {
            return Ok(self.entry(id));
        }
        let Some(el) = self.els.get(id).cloned().or_else(|| self.from_window(id)) else { return Ok(None) };
        match unsafe { el.BuildUpdatedCache(&self.one) } {
            Ok(new) => {
                let mut n = node(&new, id.to_string(), 0);
                // What is left of a control that is gone answers with nothing.
                if n.rect.empty() && n.name.is_empty() && n.role == "custom" {
                    return Ok(None);
                }
                if n.value.is_none() && n.role == "document" && !n.secret {
                    n.value = words(&new);
                }
                Ok(Some(n))
            }
            Err(_) => Ok(None),
        }
    }

    fn under(&mut self, window: u64, x: i32, y: i32, until: &str) -> Result<Option<Vec<Node>>> {
        Ok(self.lies_under(hwnd(window), x, y, until))
    }

    fn focus(&mut self) -> Result<Focus> {
        if alone::is() {
            return Ok(self.has_keyboard());
        }
        let front = beside::front();
        let node = unsafe { self.uia.GetFocusedElementBuildCache(&self.one) }.ok().map(|el| {
            let id = runtime_id(&el).unwrap_or_else(|| "focus".into());
            let mut n = node(&el, id.clone(), 0);
            if n.value.is_none() && n.role == "document" && !n.secret {
                n.value = words(&el);
            }
            self.els.insert(id, el);
            n
        });
        Ok(Focus { window: front.0 as usize as u64, secret: false, node })
    }

    fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        if alone::is() {
            alone::acts();
        }
        if id.starts_with(menus::MARK) {
            return if *act == Act::Press { menus::take(id) } else { Ok(false) };
        }
        let Some(el) = self.els.get(id).cloned() else { return Ok(false) };
        // A program that opens a dialog answers only when that is closed: it
        // has done it all the same.
        let done = |r: windows::core::Result<()>| match r {
            Ok(()) => true,
            Err(e) => matches!(e.code().0 as u32, 0x8013_1505 | 0x8001_0105 | 0x8001_011f),
        };
        unsafe {
            Ok(match act {
                Act::Press if beside::pushed(&el) => true,
                Act::Press => el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok_and(|p| done(p.Invoke())),
                Act::Toggle => el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).is_ok_and(|p| done(p.Toggle())),
                Act::Select => {
                    let ok = el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok_and(|p| done(p.Select()));
                    if ok {
                        self.chosen(&el);
                    }
                    ok
                }
                Act::Scroll { down, right } => self.scroll(&el, *down, *right),
                Act::Open(open) => el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId).is_ok_and(|p| done(if *open { p.Expand() } else { p.Collapse() })),
                Act::Show => el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId).is_ok_and(|p| done(p.ScrollIntoView())),
                Act::Focus => el.SetFocus().is_ok(),
                Act::Mark => el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId).and_then(|p| p.DocumentRange()).is_ok_and(|all| done(all.Select())),
                Act::Write(text) => self.write_over(&el, text).is_some_and(done),
                Act::Bring(name) => el.GetCurrentPatternAs::<IUIAutomationItemContainerPattern>(UIA_ItemContainerPatternId).is_ok_and(|p| {
                    let next = |after: Option<&IUIAutomationElement>| p.FindItemByProperty(after, UIA_NamePropertyId, &words_in(name)).ok();
                    let Some(one) = next(None).filter(|one| next(Some(one)).is_none()) else { return false };
                    if let Ok(p) = one.GetCurrentPatternAs::<IUIAutomationVirtualizedItemPattern>(UIA_VirtualizedItemPatternId) {
                        let _ = p.Realize();
                    }
                    one.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId).is_ok_and(|p| done(p.ScrollIntoView()))
                }),
                Act::Set(text) => {
                    if self.choose(&el, text) {
                        return Ok(true);
                    }
                    // A number goes to what holds it, not into its field.
                    if let (Ok(p), Ok(n)) = (el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId), text.trim().parse::<f64>()) {
                        if done(p.SetValue(n)) && p.CurrentValue().is_ok_and(|now| (now - n).abs() < 1e-6) {
                            return Ok(true);
                        }
                    }
                    if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                        if done(p.SetValue(&BSTR::from(text.as_str()))) {
                            return Ok(true);
                        }
                    }
                    if self.pick(&el, text) {
                        return Ok(true);
                    }
                    match (el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId), text.trim().parse::<f64>()) {
                        (Ok(p), Ok(n)) => done(p.SetValue(n)),
                        _ => false,
                    }
                }
            })
        }
    }

    fn capture(&mut self, area: Rect) -> Result<Picture> {
        if area.empty() {
            return Ok(Picture::default());
        }
        if alone::is() {
            return alone::picture(area);
        }
        if let Some(p) = eyes::see(area, &mut self.last) {
            return Ok(p);
        }
        unsafe {
            let screen = GetDC(None);
            let shot = Canvas::new(screen, area.w, area.h).and_then(|c| BitBlt(c.dc, 0, 0, area.w, area.h, Some(screen), area.x, area.y, SRCCOPY).map_err(bad("the screen cannot be read (it may be locked)")).map(|_| c.picture()));
            ReleaseDC(None, screen);
            shot
        }
    }

    fn next(&mut self, most: Duration) {
        if alone::is() || !eyes::next(most, &self.last) {
            std::thread::sleep(most);
        }
    }

    fn stirred(&mut self, most: Duration) -> Stirred {
        std::thread::sleep(most);
        let places = eyes::drawn();
        let mut windows = false;
        if self.watches.is_none_or(|w| w.1.elapsed() > Duration::from_millis(45)) {
            let now = stand();
            windows = self.watches.replace((now, Instant::now())).is_none_or(|w| w.0 != now);
        }
        Stirred { told: places.is_some(), places: places.unwrap_or_default(), windows }
    }

    fn notices(&mut self) -> Result<Vec<Window>> {
        Ok(self.hints.clone())
    }

    fn rest(&mut self) {
        if self.watches.take().is_some() {
            eyes::unwatched();
        }
        eyes::rest();
        if self.held.is_empty() {
            self.keeper = None;
        }
    }

    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        let w = hwnd(window);
        unsafe {
            if IsHungAppWindow(w).as_bool() || IsIconic(w).as_bool() {
                return Ok(None);
            }
            let mut r = RECT::default();
            GetWindowRect(w, &mut r).map_err(bad("the window is gone"))?;
            let (outer, inner) = (rect(r), Self::frame(w));
            if outer.empty() {
                return Ok(None);
            }
            let screen = GetDC(None);
            let shot = Canvas::new(screen, outer.w, outer.h).map(|c| PrintWindow(w, c.dc, PW_RENDERFULLCONTENT).as_bool().then(|| c.picture()));
            ReleaseDC(None, screen);
            Ok(shot?.map(|p| p.cut(Rect::new(inner.x - outer.x, inner.y - outer.y, inner.w, inner.h))))
        }
    }

    fn at(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        let w = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
        Ok((!w.is_invalid()).then_some(w.0 as usize as u64))
    }

    fn pointer(&mut self) -> Result<Pointer> {
        if alone::is() {
            return Ok(Pointer { x: self.at.0, y: self.at.1, hidden: false, esc: false });
        }
        let mut info = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        let known = unsafe { GetCursorInfo(&mut info) }.is_ok();
        // Held right now; what was pressed before does not count.
        let esc = unsafe { GetAsyncKeyState(0x1b) } < 0;
        Ok(Pointer { x: info.ptScreenPos.x, y: info.ptScreenPos.y, hidden: !known || info.flags != CURSOR_SHOWING, esc })
    }

    fn person(&mut self) -> Result<Person> {
        Ok(if alone::is() { Person::NOBODY } else { self.now() })
    }

    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        self.would_take(window, node, step)
    }

    fn ready(&mut self, window: u64, node: &str) -> Result<()> {
        self.settle(hwnd(window), node);
        Ok(())
    }

    fn mend(&mut self, window: u64, at: (i32, i32), steps: &[Step]) -> Result<()> {
        self.takes_over(hwnd(window), at, steps);
        self.let_go();
        Ok(())
    }

    fn deliver(&mut self, window: u64, node: Option<&str>, steps: &[Step]) -> Result<()> {
        for s in steps {
            if let Step::Move { x, y } = s {
                self.at = (*x, *y);
            }
        }
        self.hand(window, node, steps)
    }

    fn cursor(&mut self, at: Option<(i32, i32)>, window: u64) {
        if (at.is_some() || self.cursor.is_some()) && !alone::is() {
            self.cursor.get_or_insert_with(cursor::Cursor::start).go(at, window);
        }
    }

    fn input(&mut self, steps: &[Step]) -> Result<()> {
        for s in steps {
            if alone::is() {
                // It would go to the person's desktop, or nowhere.
                let Step::Move { x, y } = s else { return Err("there is no real mouse and keyboard on this screen".into()) };
                self.at = (*x, *y);
                continue;
            }
            match s {
                Step::Move { x, y } => {
                    let (l, t, w, h) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN)) };
                    // The middle of the pixel, in 65536ths of all screens.
                    let part = |v: i32, from: i32, size: i32| (((v - from) as i64 * 65_536 + 32_768) / size.max(1) as i64) as i32;
                    self.send(&[self.mouse(part(*x, l, w), part(*y, t, h), 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)])?;
                    let mut p = POINT::default();
                    if unsafe { GetCursorPos(&mut p) }.is_ok() && (p.x, p.y) != (*x, *y) {
                        let _ = unsafe { SetCursorPos(*x, *y) };
                    }
                }
                Step::MoveBy { x, y } => self.send(&[self.mouse(*x, *y, 0, MOUSEEVENTF_MOVE)])?,
                Step::Down { button, .. } | Step::Up { button, .. } => {
                    // For a left hand the buttons are the other way round.
                    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
                    let down = matches!(s, Step::Down { .. });
                    let flags = match (button, swapped, down) {
                        (Button::Left, false, true) | (Button::Right, true, true) => MOUSEEVENTF_LEFTDOWN,
                        (Button::Left, false, false) | (Button::Right, true, false) => MOUSEEVENTF_LEFTUP,
                        (Button::Right, false, true) | (Button::Left, true, true) => MOUSEEVENTF_RIGHTDOWN,
                        (Button::Right, false, false) | (Button::Left, true, false) => MOUSEEVENTF_RIGHTUP,
                        (Button::Middle, _, true) => MOUSEEVENTF_MIDDLEDOWN,
                        (Button::Middle, _, false) => MOUSEEVENTF_MIDDLEUP,
                    };
                    if down {
                        self.held.push(s.clone());
                        self.owe();
                    }
                    self.send(&[self.mouse(0, 0, 0, flags)])?;
                    if !down {
                        self.held.retain(|h| !matches!(h, Step::Down { button: b, .. } if b == button));
                        self.owe();
                    }
                }
                Step::Wheel { down, right } => {
                    if *down != 0 {
                        self.send(&[self.mouse(0, 0, -down * 120, MOUSEEVENTF_WHEEL)])?;
                    }
                    if *right != 0 {
                        self.send(&[self.mouse(0, 0, right * 120, MOUSEEVENTF_HWHEEL)])?;
                    }
                }
                Step::Press { key } => {
                    let keys = self.keys(key, false)?;
                    self.held.push(s.clone());
                    self.owe();
                    self.send(&keys)?;
                }
                Step::Let { key } => {
                    let keys = self.keys(key, true)?;
                    self.held.retain(|h| !matches!(h, Step::Press { key: k } if k == key));
                    self.send(&keys)?;
                    self.owe();
                }
                Step::Text { text } => {
                    let all: Vec<INPUT> = text.encode_utf16().flat_map(|u| [unicode(u, false), unicode(u, true)]).collect();
                    self.send(&all)?;
                }
            }
        }
        Ok(())
    }

    fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
        let w = hwnd(id);
        unsafe {
            if !IsWindow(Some(w)).as_bool() {
                return Err("that window is closed".into());
            }
            match what {
                WindowDo::Focus if alone::is() => {
                    if IsIconic(w).as_bool() {
                        let _ = ShowWindowAsync(w, SW_RESTORE);
                        let end = Instant::now() + Duration::from_millis(500);
                        while IsIconic(w).as_bool() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    self.enters(w);
                }
                WindowDo::Focus => {
                    if IsIconic(w).as_bool() {
                        // Not waited for longer: its program may not answer.
                        let _ = ShowWindowAsync(w, SW_RESTORE);
                        let end = Instant::now() + Duration::from_millis(500);
                        while IsIconic(w).as_bool() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                    let front = || GetForegroundWindow() == w;
                    let _ = SetForegroundWindow(w);
                    if !front() {
                        // Only the program that had the last input may do it.
                        let _ = self.send(&[self.mouse(0, 0, 0, MOUSEEVENTF_MOVE)]);
                        let _ = SetForegroundWindow(w);
                    }
                    if !front() {
                        // What the system does for Alt+Tab: Alt lifts the lock.
                        // Joining the input of the window in front would do it
                        // too, but whoever shares a queue may have to wait for
                        // the others in it, and that one is the person's.
                        let alt = [self.keys("alt", false)?, self.keys("alt", true)?].concat();
                        let _ = self.send(&alt);
                        let _ = SetForegroundWindow(w);
                    }
                }
                WindowDo::Move { x, y } => {
                    let mut r = RECT::default();
                    GetWindowRect(w, &mut r).map_err(bad("the window is gone"))?;
                    let seen = Self::frame(w);
                    SetWindowPos(w, None, x - (seen.x - r.left), y - (seen.y - r.top), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).map_err(bad("the window cannot be moved"))?;
                }
                WindowDo::Size { w: wide, h: high } => {
                    let mut r = RECT::default();
                    GetWindowRect(w, &mut r).map_err(bad("the window is gone"))?;
                    let (outer, seen) = (rect(r), Self::frame(w));
                    SetWindowPos(w, None, 0, 0, wide + outer.w - seen.w, high + outer.h - seen.h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).map_err(bad("the window's size cannot be changed"))?;
                }
                WindowDo::Minimise => {
                    let _ = ShowWindowAsync(w, SW_MINIMIZE);
                }
                WindowDo::Maximise => {
                    let _ = ShowWindowAsync(w, SW_MAXIMIZE);
                }
                WindowDo::Restore => {
                    let _ = ShowWindowAsync(w, SW_SHOWNOACTIVATE);
                }
                WindowDo::Behind { id } => SetWindowPos(w, Some(hwnd(id)), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS).map_err(bad("the window cannot be put behind another"))?,
                WindowDo::Close => PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0)).map_err(bad("the window cannot be closed"))?,
            }
        }
        Ok(())
    }

    fn open(&mut self, name: &str, args: &[String]) -> Result<()> {
        if alone::is() {
            alone::acts();
            return crate::own::start(name, args);
        }
        let args = command_line(args);
        let name = match name.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => format!("{}{rest}", std::env::var("USERPROFILE").unwrap_or_default()),
            _ => name.to_string(),
        };
        let first = match shell_open(&name, &args) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        let low = squash(&name).to_lowercase();
        let low = low.trim_end_matches(".exe");
        let mut fits: Vec<(u8, usize, String, String)> = installed()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(called, id)| {
                let c = called.to_lowercase();
                let rank = if c == low {
                    0
                } else if c.starts_with(low) {
                    1
                } else if low.split(' ').all(|x| c.contains(x)) {
                    2
                } else {
                    return None;
                };
                Some((rank, c.len(), called, id))
            })
            .collect();
        fits.sort();
        match fits.first() {
            Some((_, _, _, id)) => shell_open(&format!("shell:AppsFolder\\{id}"), &args).map_err(bad("it did not start")),
            None => Err(format!("\"{name}\" is no program, file or address here ({})", first.message().trim())),
        }
    }

    fn clipboard(&mut self) -> Result<String> {
        if alone::is() {
            return Ok(alone::copied());
        }
        unsafe {
            for name in ["ExcludeClipboardContentFromMonitorProcessing", "Clipboard Viewer Ignore"] {
                let f = RegisterClipboardFormatW(&HSTRING::from(name));
                if f != 0 && IsClipboardFormatAvailable(f).is_ok() {
                    return Err("the clipboard holds something a program marked as secret (a password, most likely): it is not read".into());
                }
            }
            let _open = Board::open()?;
            let Ok(h) = GetClipboardData(13) else { return Ok(String::new()) };
            let h = HGLOBAL(h.0);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return Ok(String::new());
            }
            let text = wide(std::slice::from_raw_parts(p, GlobalSize(h) / 2));
            let _ = GlobalUnlock(h);
            Ok(text.replace("\r\n", "\n"))
        }
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        if alone::is() {
            alone::copy(text);
            return Ok(());
        }
        let units: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
        unsafe {
            let _open = Board::open()?;
            EmptyClipboard().map_err(bad("the clipboard"))?;
            let h = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2).map_err(bad("the clipboard"))?;
            let p = GlobalLock(h) as *mut u16;
            if p.is_null() {
                return Err("the clipboard has no room".into());
            }
            std::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            let _ = GlobalUnlock(h);
            SetClipboardData(13, Some(HANDLE(h.0))).map_err(bad("the clipboard"))?;
        }
        Ok(())
    }

    fn own(&mut self) -> Vec<u32> {
        self.own.clone()
    }

    fn closed(&mut self) -> Option<String> {
        if alone::is() {
            return None;
        }
        const WHY: &str = "Windows shows its own security question, or the screen is locked";
        unsafe {
            let Ok(d) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return Some(WHY.into()) };
            let mut name = [0u16; 128];
            let known = GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(name.as_mut_ptr() as *mut c_void), 256, None).is_ok();
            let _ = CloseDesktop(d);
            (known && wide(&name).eq_ignore_ascii_case("winlogon")).then(|| WHY.into())
        }
    }

    fn release(&mut self) {
        self.let_go();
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
    fn arguments_come_out_as_they_went_in() {
        let line = |a: &[&str]| command_line(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(line(&["a", "b c"]), "a \"b c\"");
        assert_eq!(line(&["C:\\my dir\\", "say \"hi\""]), "\"C:\\my dir\\\\\" \"say \\\"hi\\\"\"");
        assert_eq!(line(&[""]), "\"\"");
    }

    #[test]
    fn every_named_key_has_a_code() {
        for k in ["ctrl", "win", "enter", "f1", "f24", "num0", "pagedown", "playpause"] {
            assert!(virtual_key(k).is_some(), "{k}");
        }
        assert_eq!(virtual_key("f5"), Some((0x74, false)));
        assert_eq!(virtual_key("a"), None);
    }
}

/// What a window is, for the tests: its class, title and program.
#[doc(hidden)]
pub fn describe(id: u64) -> String {
    let w = hwnd(id);
    let mut title = [0u16; 128];
    let mut pid = 0;
    unsafe {
        GetWindowTextW(w, &mut title);
        GetWindowThreadProcessId(w, Some(&mut pid));
        let root = GetAncestor(w, GA_ROOTOWNER);
        format!("{} {:?} of process {pid}, visible {}, belongs to {}", class(w), wide(&title), IsWindowVisible(w).as_bool(), root.0 as usize)
    }
}
