//! The prompts sent before, in this session and others.
//!
//! `history.txt` keeps the format it always had (`#V2`, one entry a line,
//! `\n` and `\\` escaped), so other versions of Meccha read and write the
//! same file. An entry with a paste holds its label there; the text itself
//! goes to `history-pastes.jsonl` next to it, readable by its owner only,
//! as the history is.

use super::paste;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const VERSION: &str = "#V2";
/// Prompts kept.
const MOST: usize = 1000;
/// Bytes of pastes kept: past it the oldest go.
const MOST_PASTED: usize = 16 << 20;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    /// As shown, with pastes as labels.
    text: String,
    /// The pastes in it: label and text.
    pastes: Vec<(String, String)>,
}

#[derive(Default)]
pub(crate) struct History {
    entries: VecDeque<Entry>,
    /// Where it is kept; nowhere in tests and for a home that cannot be
    /// written.
    path: Option<PathBuf>,
    /// The file as this session last left it: untouched since, new entries
    /// are only appended.
    left: Option<(SystemTime, u64, usize)>,
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

fn unescape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                // Not written by us: as it stands.
                _ => return line.to_string(),
            },
            c => out.push(c),
        }
    }
    out
}

/// An advisory lock on the file, held until it is closed.
fn locked(file: File) -> std::io::Result<File> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

fn open(path: &Path) -> std::io::Result<File> {
    let file = locked(OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(path)?)?;
    // One made by another program, or restored from a backup.
    let _ = file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
    Ok(file)
}

fn read_lines(file: &mut File) -> std::io::Result<Vec<String>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).lines().map(str::to_string).collect())
}

/// The prompts in a history file's lines, oldest first.
fn prompts(lines: Vec<String>) -> Vec<String> {
    let v2 = lines.first().is_some_and(|l| l == VERSION);
    let read = |line: String| paste::without_marks(&if v2 { unescape(&line) } else { line });
    lines.into_iter().skip(usize::from(v2)).filter(|l| !l.is_empty()).map(read).collect()
}

impl History {
    pub(crate) fn load(path: &Path) -> Self {
        let mut history = Self { path: Some(path.to_path_buf()), ..Self::default() };
        let Ok(mut file) = open(path) else { return history };
        let kept = read_lines(&mut file).map(prompts).unwrap_or_default();
        let pastes = history.load_pastes();
        for text in kept {
            let pastes = pastes.iter().rev().find(|(entry, _)| *entry == text).map(|(_, p)| p.clone()).unwrap_or_default();
            history.push(Entry { text, pastes });
        }
        history
    }

    fn pastes_path(&self) -> Option<PathBuf> {
        Some(self.path.as_ref()?.with_file_name("history-pastes.jsonl"))
    }

    /// `(entry, [(label, text)])` of every entry with pastes.
    fn load_pastes(&self) -> Vec<(String, Vec<(String, String)>)> {
        let Some(path) = self.pastes_path().filter(|p| p.exists()) else { return Vec::new() };
        let Ok(lines) = open(&path).and_then(|mut f| read_lines(&mut f)) else { return Vec::new() };
        lines.iter().filter_map(|line| serde_json::from_str(line).ok()).collect()
    }

    fn push(&mut self, entry: Entry) -> bool {
        if entry.text.trim().is_empty() || self.entries.back() == Some(&entry) {
            return false;
        }
        self.entries.push_back(entry);
        while self.entries.len() > MOST {
            self.entries.pop_front();
        }
        true
    }

    /// Remember a prompt, and write it down at once: a session that is
    /// killed keeps its own.
    pub(crate) fn add(&mut self, draft: &str) {
        let pastes = draft
            .chars()
            .filter(|c| paste::is_mark(*c))
            .filter_map(|mark| Some((paste::label_of(mark)?, paste::text_of(mark)?)))
            .collect();
        let entry = Entry { text: paste::shown(draft), pastes };
        if self.push(entry.clone()) {
            // Without a history to write, there is only this session's.
            let _ = self.write(&entry);
        }
    }

    fn write(&mut self, entry: &Entry) -> std::io::Result<()> {
        let Some(path) = self.path.clone() else { return Ok(()) };
        let mut file = open(&path)?;
        let meta = file.metadata()?;
        let line = format!("{}\n", escape(&entry.text));
        let count = match self.left {
            Some((at, size, count)) if (at, size) == (meta.modified()?, meta.len()) && count < MOST => {
                file.seek(SeekFrom::End(0))?;
                file.write_all(line.as_bytes())?;
                count + 1
            }
            // Another session wrote meanwhile: its prompts stay.
            _ => {
                let mut kept = prompts(read_lines(&mut file)?);
                if kept.last() != Some(&entry.text) {
                    kept.push(entry.text.clone());
                }
                let from = kept.len().saturating_sub(MOST);
                let mut out = format!("{VERSION}\n");
                for text in &kept[from..] {
                    out.push_str(&escape(text));
                    out.push('\n');
                }
                file.seek(SeekFrom::Start(0))?;
                file.set_len(0)?;
                file.write_all(out.as_bytes())?;
                kept.len() - from
            }
        };
        let meta = file.metadata()?;
        self.left = Some((meta.modified()?, meta.len(), count));
        if !entry.pastes.is_empty() {
            self.write_pastes(entry)?;
        }
        Ok(())
    }

    fn write_pastes(&self, entry: &Entry) -> std::io::Result<()> {
        let Some(path) = self.pastes_path() else { return Ok(()) };
        let line = format!("{}\n", serde_json::to_string(&(&entry.text, &entry.pastes))?);
        if line.len() > MOST_PASTED {
            return Ok(());
        }
        let mut file = open(&path)?;
        let size = file.metadata()?.len() as usize;
        if size + line.len() <= MOST_PASTED {
            file.seek(SeekFrom::End(0))?;
            return file.write_all(line.as_bytes());
        }
        // Full: keep the newest half, so this happens rarely.
        let lines = read_lines(&mut file)?;
        let mut room = (MOST_PASTED / 2).saturating_sub(line.len());
        let mut kept: Vec<&str> = Vec::new();
        for old in lines.iter().rev() {
            match room.checked_sub(old.len() + 1) {
                Some(left) => room = left,
                None => break,
            }
            kept.push(old);
        }
        let mut out = String::new();
        for old in kept.iter().rev() {
            out.push_str(old);
            out.push('\n');
        }
        out.push_str(&line);
        file.seek(SeekFrom::Start(0))?;
        file.set_len(0)?;
        file.write_all(out.as_bytes())
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entry `at` as shown.
    pub(crate) fn text(&self, at: usize) -> Option<&str> {
        self.entries.get(at).map(|e| e.text.as_str())
    }

    /// Entry `at` as a draft, its pastes whole again.
    pub(crate) fn draft(&self, at: usize) -> Option<String> {
        let entry = self.entries.get(at)?;
        let mut draft = entry.text.clone();
        for (label, text) in &entry.pastes {
            draft = draft.replacen(label, &paste::store(text.clone()), 1);
        }
        Some(draft)
    }

    /// The newest entry before `before` that contains `query`, ignoring
    /// case unless the query has a capital.
    pub(crate) fn find(&self, query: &str, before: usize) -> Option<usize> {
        (0..before.min(self.len())).rev().find(|at| self.entries[*at].holds(query))
    }

    /// The oldest entry after `after` that does.
    pub(crate) fn find_after(&self, query: &str, after: usize) -> Option<usize> {
        (after + 1..self.len()).find(|at| self.entries[*at].holds(query))
    }
}

impl Entry {
    fn holds(&self, query: &str) -> bool {
        place(&self.text, query).is_some()
    }
}

/// Where `query` stands in `text`, as [`History::find`] looks for it.
pub(crate) fn place(text: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    if query.chars().any(char::is_uppercase) {
        return text.find(query).map(|at| at..at + query.len());
    }
    let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
    text.char_indices().find_map(|(at, _)| {
        let mut rest = text[at..].char_indices();
        let mut end = at;
        for q in query.chars() {
            let (i, c) = rest.next()?;
            if lower(c) != lower(q) {
                return None;
            }
            end = at + i + c.len_utf8();
        }
        Some(at..end)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_stays_what_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.txt");
        std::fs::write(&path, "#V2\nfirst\nC:\\\\dir\\nline two\n").unwrap();
        let mut one = History::load(&path);
        let mut two = History::load(&path);
        assert_eq!(one.text(1), Some("C:\\dir\nline two"));
        one.add("from one");
        two.add("from\ntwo \\n");
        one.add("again");
        one.add("again");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "#V2\nfirst\nC:\\\\dir\\nline two\nfrom one\nfrom\\ntwo \\\\n\nagain\n");
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        // Written before there was a version.
        std::fs::write(&path, "old\\n\nstyle\n").unwrap();
        assert_eq!(History::load(&path).text(0), Some("old\\n"));
    }

    #[test]
    fn a_paste_comes_back_with_its_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.txt");
        let text: String = (1..=30).map(|i| format!("row {i}\n")).collect();
        let draft = format!("explain {}", paste::store(text.clone()));
        History::load(&path).add(&draft);
        let later = History::load(&path);
        assert!(later.text(0).unwrap().starts_with("explain [Pasted text #"));
        assert_eq!(paste::expand(&later.draft(0).unwrap()), format!("explain {}", text.trim_end()));
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(dir.path().join("history-pastes.jsonl")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn search_ignores_case_until_a_capital_is_typed() {
        let mut history = History::default();
        for text in ["Fix the parser", "run tests", "fix docs"] {
            history.add(text);
        }
        assert_eq!(history.find("fix", 3), Some(2));
        assert_eq!(history.find("fix", 2), Some(0));
        assert_eq!(history.find("Fix", 3), Some(0));
        assert_eq!(history.find_after("fix", 0), Some(2));
        assert_eq!(history.find("nope", 3), None);
        assert_eq!(place("Größe FIX", "fix"), Some(8..11));
    }
}
