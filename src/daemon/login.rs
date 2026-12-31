//! The background part comes back with the computer.
//!
//! "Every Monday at seven" is no use when the computer was started again in
//! between and nobody typed a command. So the person can have the daemon
//! started when they sign in: for them alone, without an administrator, and
//! taken back with one command. It then starts only while a mission waits to
//! go on, so on other days nothing runs.
//!
//! Windows has an entry in the registry of the person, macOS a launch agent,
//! a Linux desktop an autostart file. A Linux without a desktop, and one
//! that Windows opens, has no such moment; there it says so.

use std::path::{Path, PathBuf};

const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Meccha";

/// What makes the system start it.
#[derive(Debug, PartialEq)]
enum Entry {
    File { path: PathBuf, text: String },
    Registry { line: String },
}

fn entry(os: &str, home: &Path, config: &Path, exe: &str, desktop: bool, in_windows: bool) -> Result<Entry, String> {
    match os {
        // Without the headless host a black window would flash up.
        "windows" => Ok(Entry::Registry { line: format!("conhost.exe --headless \"{exe}\" daemon start --waiting") }),
        "macos" => {
            let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
            let words: String = [exe.as_str(), "daemon", "start", "--waiting"].iter().map(|w| format!("<string>{w}</string>")).collect();
            Ok(Entry::File {
                path: home.join("Library/LaunchAgents/meccha.daemon.plist"),
                // What it starts lives on after it has ended.
                text: format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>meccha.daemon</string><key>ProgramArguments</key><array>{words}</array><key>RunAtLoad</key><true/><key>AbandonProcessGroup</key><true/></dict></plist>\n"),
            })
        }
        _ if in_windows => Err("This Linux runs inside Windows and starts only when somebody opens it, so nothing here can start with the computer. The Windows version of Meccha can.".into()),
        _ if !desktop => Err("Nobody signs in to a desktop here, so there is no moment to start at. A line in the system's own scheduler does it: @reboot meccha daemon start --waiting (crontab -e).".into()),
        _ => Ok(Entry::File {
            path: config.join("autostart/meccha.desktop"),
            text: format!("[Desktop Entry]\nType=Application\nName=Meccha\nComment=Goes on with background missions\nExec=\"{}\" daemon start --waiting\nTerminal=false\nNoDisplay=true\n", exe.replace('\\', "\\\\").replace('"', "\\\"")),
        }),
    }
}

fn here() -> Result<Entry, String> {
    // Settings in a place of their own are not found again at the next start.
    if std::env::var_os("MECCHA_CONFIG_DIR").is_some() {
        return Err("This Meccha has its settings in a folder of its own (MECCHA_CONFIG_DIR), which the system would not know when it starts.".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("The program's own place is not known: {e}"))?;
    let home = dirs::home_dir().ok_or("The home folder is not known")?;
    let config = dirs::config_dir().ok_or("The settings folder is not known")?;
    let desktop = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some());
    entry(std::env::consts::OS, &home, &config, &exe.to_string_lossy(), desktop, super::notify::is_wsl())
}

fn registry(args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new("reg").args(args).output().map_err(|e| format!("The registry could not be reached: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

fn put(entry: &Entry, value: &str) -> Result<(), String> {
    match entry {
        Entry::Registry { line } => registry(&["add", KEY, "/v", value, "/t", "REG_SZ", "/d", line, "/f"]),
        Entry::File { path, text } => {
            let folder = path.parent().ok_or("It has no folder")?;
            std::fs::create_dir_all(folder).and_then(|()| std::fs::write(path, text)).map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

fn there(entry: &Entry, value: &str) -> bool {
    match entry {
        Entry::Registry { .. } => registry(&["query", KEY, "/v", value]).is_ok(),
        Entry::File { path, .. } => path.exists(),
    }
}

fn take(entry: &Entry, value: &str) -> Result<(), String> {
    if !there(entry, value) {
        return Ok(());
    }
    match entry {
        Entry::Registry { .. } => registry(&["delete", KEY, "/v", value, "/f"]),
        Entry::File { path, .. } => std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display())),
    }
}

/// Start with the computer from now on, or no longer.
pub fn set(on: bool) -> Result<(), String> {
    let entry = here()?;
    if on { put(&entry, VALUE) } else { take(&entry, VALUE) }
}

/// Whether it does; `None` where it cannot.
pub fn is_on() -> Option<bool> {
    here().ok().map(|entry| there(&entry, VALUE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(os: &str, desktop: bool, in_windows: bool) -> Result<Entry, String> {
        entry(os, Path::new("/home/ada"), Path::new("/home/ada/.config"), "/opt/my tools/meccha", desktop, in_windows)
    }

    #[test]
    fn each_system_has_its_own_way_and_where_there_is_none_it_says_so() {
        assert_eq!(of("windows", true, false).unwrap(), Entry::Registry { line: "conhost.exe --headless \"/opt/my tools/meccha\" daemon start --waiting".into() });
        let Entry::File { path, text } = of("macos", true, false).unwrap() else { panic!() };
        assert!(path.ends_with("LaunchAgents/meccha.daemon.plist") && text.contains("<string>/opt/my tools/meccha</string><string>daemon</string><string>start</string><string>--waiting</string>"), "{text}");
        let Entry::File { path, text } = of("linux", true, false).unwrap() else { panic!() };
        assert!(path.ends_with("autostart/meccha.desktop") && text.contains("Exec=\"/opt/my tools/meccha\" daemon start --waiting\n"), "{text}");
        assert!(of("linux", true, true).unwrap_err().contains("Windows version"));
        assert!(of("linux", false, false).unwrap_err().contains("@reboot"));
    }

    /// The real entry of this system, under another name, put and taken away.
    #[test]
    fn it_is_put_there_and_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let entry = entry(std::env::consts::OS, dir.path(), dir.path(), "meccha", true, false).unwrap();
        let name = format!("MecchaTest{}", std::process::id());
        assert!(!there(&entry, &name));
        put(&entry, &name).unwrap();
        assert!(there(&entry, &name));
        take(&entry, &name).unwrap();
        assert!(!there(&entry, &name));
        take(&entry, &name).unwrap();
    }
}
