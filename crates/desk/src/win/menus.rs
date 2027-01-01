//! The entries of a window's own menus, also while the menus are closed:
//! listed with what leads to them, and chosen without opening anything.

use super::*;

/// How their ids begin: menu.<window>.<menu>.<place in it>
pub(super) const MARK: &str = "menu.";

fn words(menu: HMENU, at: i32) -> (String, String) {
    let mut buf = [0u16; 260];
    let n = unsafe { GetMenuStringW(menu, at as u32, Some(&mut buf), MF_BYPOSITION) }.max(0) as usize;
    let all = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    let (name, keys) = all.split_once('\t').unwrap_or((&all, ""));
    // `&&` is a real one.
    (squash(&name.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&")), squash(keys))
}

fn parts(id: &str) -> Option<(HWND, HMENU, i32)> {
    let mut all = id.strip_prefix(MARK)?.split('.');
    let mut next = || all.next()?.parse::<i64>().ok();
    let (w, menu, at) = (next()?, next()?, next()?);
    Some((HWND(w as isize as *mut c_void), HMENU(menu as isize as *mut c_void), at as i32))
}

/// Have the program bring its entries up to date, as before they are shown.
fn refresh(w: HWND, menu: HMENU) {
    for msg in [WM_INITMENU, WM_INITMENUPOPUP] {
        let _ = unsafe { SendMessageTimeoutW(w, msg, WPARAM(menu.0 as usize), LPARAM(0), SMTO_ABORTIFHUNG, 200, None) };
    }
}

/// Choose an entry. `false`: it only leads to others.
pub(super) fn take(id: &str) -> Result<bool> {
    let (w, menu, at) = parts(id).ok_or("that menu entry is gone")?;
    if alone::is_menu(w) {
        return alone::chooses(w, menu, at).map(|()| true);
    }
    unsafe {
        refresh(w, menu);
        let state = GetMenuState(menu, at as u32, MF_BYPOSITION);
        if state == u32::MAX {
            return Err("that menu entry is gone".into());
        }
        if state & 3 != 0 {
            return Err("that menu entry is disabled just now: nothing was done".into());
        }
        let number = GetMenuItemID(menu, at);
        if number == u32::MAX {
            return Ok(false);
        }
        let mut info = MENUINFO { cbSize: std::mem::size_of::<MENUINFO>() as u32, fMask: MIM_STYLE, ..Default::default() };
        let by_place = GetMenuInfo(menu, &mut info).is_ok() && info.dwStyle.contains(MNS_NOTIFYBYPOS);
        let done = if by_place { PostMessageW(Some(w), WM_MENUCOMMAND, WPARAM(at as usize), LPARAM(menu.0 as isize)) } else { PostMessageW(Some(w), WM_COMMAND, WPARAM(number as usize), LPARAM(0)) };
        done.map_err(bad("the window does not let the choice through (it may run as administrator)"))?;
    }
    Ok(true)
}

impl Windows {
    pub(super) fn menus(&mut self, w: HWND, out: &mut Tree) {
        // One that is open says what is in it only on the desktop that is
        // shown.
        if let Some(menu) = Some(w).filter(|w| alone::is_menu(*w)).and_then(alone::shown_in) {
            for i in 0..unsafe { GetMenuItemCount(Some(menu)) } {
                let name = words(menu, i).0;
                if !name.is_empty() {
                    let id = format!("{MARK}{}.{}.{i}", w.0 as isize, menu.0 as isize);
                    self.entries.insert(id.clone(), name);
                    out.nodes.extend(self.entry(&id));
                }
            }
            return;
        }
        let bar = unsafe { GetMenu(w) };
        if bar.is_invalid() {
            return;
        }
        for i in 0..unsafe { GetMenuItemCount(Some(bar)) } {
            let below = unsafe { GetSubMenu(bar, i) };
            if !below.is_invalid() {
                self.below(w, below, &words(bar, i).0, 0, out);
            }
        }
    }

    fn below(&mut self, w: HWND, menu: HMENU, path: &str, deep: usize, out: &mut Tree) {
        for i in 0..unsafe { GetMenuItemCount(Some(menu)) } {
            let name = words(menu, i).0;
            if name.is_empty() {
                continue;
            }
            let path = format!("{path} > {name}");
            let sub = unsafe { GetSubMenu(menu, i) };
            if !sub.is_invalid() {
                if deep < 8 {
                    self.below(w, sub, &path, deep + 1, out);
                }
                continue;
            }
            let id = format!("{MARK}{}.{}.{i}", w.0 as isize, menu.0 as isize);
            self.entries.insert(id.clone(), path);
            out.nodes.extend(self.entry(&id));
        }
    }

    pub(super) fn entry(&self, id: &str) -> Option<Node> {
        let ((w, menu, at), path) = (parts(id)?, self.entries.get(id)?);
        let state = unsafe { GetMenuState(menu, at as u32, MF_BYPOSITION) };
        let (name, keys) = words(menu, at);
        if state == u32::MAX || path.rsplit(" > ").next() != Some(name.as_str()) {
            return None;
        }
        // In one that is open it has a place.
        let place = Some(w).filter(|w| alone::is_menu(*w)).map(|w| {
            let mut r = RECT::default();
            if unsafe { GetMenuItemRect(None, menu, at as u32, &mut r) }.is_ok() { rect(r) } else { Windows::frame(w) }
        });
        Some(Node { id: id.into(), depth: 1, role: "menu item".into(), name: path.clone(), help: if place.is_some() { String::new() } else { name }, keys, away: place.is_none(), rect: place.unwrap_or_default(), disabled: state & 3 != 0, checked: (state & 8 != 0).then_some(true), can: vec![Can::Press], ..Node::default() })
    }
}
