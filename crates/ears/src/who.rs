//! Which processes a program is, by the name a person or a model calls it.

/// A process as the system lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    pub parent: u32,
    /// Its file without folder and ending, and what the maker calls it.
    pub names: Vec<String>,
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Whether `asked` ("chrome", "Google Chrome", "chrome.exe") means the
/// program that goes by one of these names: every word of it has to be one
/// of the name's, or the beginning of one.
pub fn means<S: AsRef<str>>(asked: &str, names: &[S]) -> bool {
    let trimmed = asked.trim();
    let asked = words(trimmed.strip_suffix(".exe").or_else(|| trimmed.strip_suffix(".app")).unwrap_or(trimmed));
    if asked.is_empty() {
        return false;
    }
    names.iter().any(|name| {
        let have = words(name.as_ref());
        have.concat() == asked.concat() || asked.iter().all(|a| have.iter().any(|h| h == a || a.chars().count() >= 4 && h.starts_with(a.as_str())))
    })
}

/// The processes at the head of what was asked for: each together with all
/// it started is the program.
pub fn heads(asked: &str, pid: Option<u32>, all: &[Process]) -> Vec<u32> {
    let find = |pid: u32| all.iter().find(|p| p.pid == pid);
    if let Some(mut here) = pid.and_then(find) {
        // Up, as long as it is the same program that started it.
        for _ in 0..32 {
            match find(here.parent).filter(|p| p.pid != here.pid && p.names.first().is_some() && p.names.first() == here.names.first()) {
                Some(parent) => here = parent,
                None => break,
            }
        }
        return vec![here.pid];
    }
    let meant: Vec<&Process> = all.iter().filter(|p| means(asked, &p.names)).collect();
    meant.iter().filter(|p| !meant.iter().any(|o| o.pid == p.parent && o.pid != p.pid)).map(|p| p.pid).collect()
}

/// Whether `pid` is one of `heads` or was started by one, however far down.
pub fn under(mut pid: u32, heads: &[u32], all: &[Process]) -> bool {
    for _ in 0..64 {
        if heads.contains(&pid) {
            return true;
        }
        match all.iter().find(|p| p.pid == pid) {
            Some(p) if p.parent != 0 && p.parent != pid => pid = p.parent,
            _ => return false,
        }
    }
    false
}

/// The processes of this system.
#[cfg(target_os = "linux")]
pub fn processes() -> Vec<Process> {
    let one = |entry: std::fs::DirEntry| -> Option<Process> {
        let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
        // The name stands in brackets and may itself hold some.
        let (head, rest) = stat.rsplit_once(')')?;
        let name = head.split_once('(')?.1.to_string();
        Some(Process { pid, parent: rest.split_whitespace().nth(1)?.parse().ok()?, names: vec![name] })
    };
    std::fs::read_dir("/proc").map(|d| d.flatten().filter_map(one).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_meant_by_its_words() {
        for (asked, name) in [("chrome", "Google Chrome"), ("Google Chrome", "chrome Google Chrome"), ("firefox", "firefox-bin"), ("Edge", "Microsoft Edge"), ("spotify.exe", "Spotify"), ("VS Code", "vscode"), ("Thunder", "Thunderbird")] {
            assert!(means(asked, &[name]), "{asked} is {name}");
        }
        for (asked, name) in [("chrome", "Chromium"), ("code", "Discord"), ("Google Chrome", "Google Drive"), ("vlc", "vlcx"), ("", "Firefox"), ("—", "Firefox"), ("a", "aplay")] {
            assert!(!means(asked, &[name]), "{asked} is not {name}");
        }
    }

    #[test]
    fn a_program_is_its_first_process_and_all_it_started() {
        let p = |pid, parent, name: &str| Process { pid, parent, names: vec![name.into()] };
        let all = [p(1, 0, "init"), p(10, 1, "chrome"), p(11, 10, "chrome"), p(12, 11, "audio"), p(20, 1, "bash"), p(21, 20, "chrome"), p(30, 1, "vlc")];
        assert_eq!(heads("chrome", None, &all), [10, 21]);
        assert_eq!(heads("whatever", Some(11), &all), [10], "up to the program's first process");
        assert_eq!(heads("vlc", Some(99), &all), [30], "a process that is gone is looked for by name");
        assert!(under(12, &[10], &all) && under(10, &[10], &all));
        assert!(!under(21, &[10], &all) && !under(30, &[10, 21], &all) && !under(77, &[10], &all));
    }
}
