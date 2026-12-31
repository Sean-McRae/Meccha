//! What X11 and Wayland desktops share: starting programs, and knowing which
//! processes are Meccha's own.

use crate::{guard, view, which, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The file a process runs, without its folder.
pub fn file_of(pid: u32) -> String {
    let link = std::fs::read_link(format!("/proc/{pid}/exe")).ok().and_then(|p| p.file_name().map(|f| f.to_string_lossy().trim_end_matches(" (deleted)").to_string()));
    link.or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|c| c.trim().to_string())).unwrap_or_default()
}

/// (its parent, its short name)
fn stat(pid: u32) -> Option<(u32, String)> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (name, rest) = (s.split_once('(')?.1.rsplit_once(')')?.0.to_string(), s.rsplit_once(')')?.1);
    Some((rest.split_whitespace().nth(1)?.parse().ok()?, name))
}

/// The processes this one runs in, up to what starts everything.
pub fn own() -> Vec<u32> {
    let mut out = Vec::new();
    let climb = |from: u32, out: &mut Vec<u32>| {
        let mut pid = from;
        while pid > 1 && !out.contains(&pid) {
            let Some((parent, name)) = stat(pid) else { break };
            if matches!(name.as_str(), "systemd" | "init" | "gnome-shell" | "plasmashell" | "kwin_wayland" | "kwin_x11" | "sway" | "Hyprland" | "xfce4-session" | "xfdesktop" | "openbox" | "i3") {
                break;
            }
            out.push(pid);
            pid = parent;
        }
    };
    climb(std::process::id(), &mut out);
    // tmux and screen run apart from the terminals that show them.
    if std::env::var_os("TMUX").is_some() || std::env::var_os("STY").is_some() {
        for pid in std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok()) {
            if stat(pid).is_some_and(|(_, n)| n.starts_with("tmux") || n == "screen") {
                climb(pid, &mut out);
            }
        }
    }
    out
}

/// Every program with an entry in the menus: what it is called, its file's
/// name, and the command.
fn installed() -> Vec<(String, String, String)> {
    let home = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{}/.local/share", std::env::var("HOME").unwrap_or_default()));
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share:/var/lib/flatpak/exports/share:/var/lib/snapd/desktop".into());
    let mut out = Vec::new();
    for d in std::iter::once(home.as_str()).chain(dirs.split(':')) {
        for f in std::fs::read_dir(Path::new(d).join("applications")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")) {
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            let mut keys = HashMap::new();
            for l in text.lines().skip_while(|l| l.trim() != "[Desktop Entry]").skip(1).take_while(|l| !l.starts_with('[')) {
                if let Some((k, v)) = l.split_once('=') {
                    keys.entry(k.trim()).or_insert(v.trim());
                }
            }
            if let (Some(name), Some(exec)) = (keys.get("Name"), keys.get("Exec")) {
                out.push((name.to_string(), f.file_stem().unwrap_or_default().to_string_lossy().into_owned(), exec.to_string()));
            }
        }
    }
    out
}

/// A command line of a menu entry as arguments, without its `%f` places.
fn split(exec: &str) -> Vec<String> {
    let (mut out, mut one, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            '\\' if quoted => one.extend(chars.next()),
            '%' => one.extend(chars.next().filter(|c| *c == '%')),
            c if c.is_whitespace() && !quoted => {
                if any || !one.is_empty() {
                    out.push(std::mem::take(&mut one));
                }
                any = false;
            }
            c => one.push(c),
        }
    }
    if any || !one.is_empty() {
        out.push(one);
    }
    out
}

/// Whether a program is made of Chromium: its resources lie beside it, or
/// beside the folder its start script is in.
fn chromes(program: &Path) -> bool {
    let at = std::fs::canonicalize(program).unwrap_or_else(|_| program.into());
    at.ancestors().skip(1).take(2).any(|d| d.join("chrome_100_percent.pak").is_file())
}

fn start(program: &Path, args: &[String]) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(program);
    // Chrome, Electron and all that is made of them name what a page holds
    // only when they are told so.
    if chromes(program) {
        c.arg("--force-renderer-accessibility");
    }
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        c.current_dir(home);
    }
    // Browsers, what is made like them, and Qt look only here, and only when
    // they start, whether they should name their controls.
    c.envs([("ACCESSIBILITY_ENABLED", "1"), ("GNOME_ACCESSIBILITY", "1"), ("QT_ACCESSIBILITY", "1"), ("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1")]);
    // Its own group: it lives on when Meccha ends.
    c.process_group(0);
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

pub fn open(name: &str, args: &[String]) -> Result<()> {
    let path = match name.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(name),
    };
    let runs = |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if name.contains("://") || name.starts_with("mailto:") || (path.is_absolute() || name.contains('/')) && path.exists() && !runs(&path) {
        let with = which("xdg-open").or_else(|| which("gio")).ok_or("nothing here opens files and addresses: install xdg-utils")?;
        let mut all = if with.ends_with("gio") { vec!["open".to_string()] } else { Vec::new() };
        all.push(if name.contains(':') { name.into() } else { path.to_string_lossy().into_owned() });
        return start(&with, &all);
    }
    if path.is_absolute() && runs(&path) {
        return start(&path, args);
    }
    if let Some(p) = which(name) {
        return start(&p, args);
    }
    let low = view::squash(name).to_lowercase();
    let all = installed();
    let hit = all.iter().find(|(n, f, _)| n.to_lowercase() == low || f.to_lowercase() == low).or_else(|| all.iter().find(|(n, f, _)| guard::same_program(name, n) || guard::same_program(name, f)));
    match hit {
        Some((_, _, exec)) => {
            let mut parts = split(exec);
            if parts.is_empty() {
                return Err(format!("the menu entry of \"{name}\" is empty"));
            }
            let first = parts.remove(0);
            parts.extend(args.iter().cloned());
            let program = if first.contains('/') { PathBuf::from(&first) } else { which(&first).unwrap_or_else(|| first.clone().into()) };
            start(&program, &parts)
        }
        None => Err(format!("\"{name}\" is no program, file or address here")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_entries_become_commands() {
        assert_eq!(split("env A=1 \"/opt/My App/run\" --x %U"), ["env", "A=1", "/opt/My App/run", "--x"]);
        assert_eq!(split("a 100%%"), ["a", "100%"]);
    }

    #[test]
    fn it_knows_itself() {
        if Path::new("/proc/self/stat").exists() {
            assert!(own().contains(&std::process::id()));
            assert!(!file_of(std::process::id()).is_empty());
        }
    }
}
