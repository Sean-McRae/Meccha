//! Names the person may say, for the engine: what Meccha already knows
//! about this project and this conversation, nearest first. Gathered in the
//! background when a prompt opens, and only for people who use voice.

use super::lock;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Terms handed to the engine at most.
const MOST: usize = 600;
/// Recently edited source files whose symbols are read.
const FILES: usize = 40;
const FILE_BYTES: u64 = 300_000;
/// Text of the conversation that is looked through, newest first.
const TALK_CHARS: usize = 60_000;

static TERMS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) fn terms() -> Vec<String> {
    lock(&TERMS).clone()
}

/// What the terms are gathered from.
pub(crate) struct Sources {
    pub cwd: PathBuf,
    /// Relative paths of the project's files.
    pub files: Vec<String>,
    /// Messages, newest first.
    pub talk: Vec<String>,
    /// Commands, agents and other names, already terms.
    pub names: Vec<String>,
}

/// Gather in the background; the next dictation uses the result.
pub(crate) fn refresh(sources: Sources) {
    std::thread::spawn(move || {
        let terms = gather(&sources);
        *lock(&TERMS) = terms;
    });
}

fn gather(sources: &Sources) -> Vec<String> {
    let mut out = Terms::default();
    let mut left = TALK_CHARS;
    for message in &sources.talk {
        for word in message.split_whitespace().take(left / 4) {
            out.identifiers(word);
        }
        left = left.saturating_sub(message.len());
        if left == 0 {
            break;
        }
    }
    if let Some(project) = sources.cwd.file_name().and_then(|n| n.to_str()) {
        out.add(project);
    }
    for name in &sources.names {
        out.add(name);
    }
    let mut recent: Vec<(SystemTime, u64, &String)> = sources
        .files
        .iter()
        .filter_map(|file| {
            let meta = std::fs::metadata(sources.cwd.join(file)).ok()?;
            Some((meta.modified().ok()?, meta.len(), file))
        })
        .collect();
    recent.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.cmp(b.2)));
    // Half of the room is for symbols, so a project with many files still
    // gets some.
    let half = out.list.len() + MOST.saturating_sub(out.list.len()) / 2;
    for (_, _, file) in &recent {
        if out.list.len() >= half {
            break;
        }
        out.file(file);
    }
    for (_, _, file) in recent.iter().filter(|(_, size, _)| *size <= FILE_BYTES).take(FILES) {
        if out.list.len() >= MOST {
            break;
        }
        let path = sources.cwd.join(file);
        for name in symbols(&path) {
            out.add(&name);
        }
    }
    out.list
}

/// Names defined in a file, from the outline the code tools use.
fn symbols(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    let Some(outline) = crate::code::outline::outline(path, &text) else { return Vec::new() };
    outline.symbols.into_iter().map(|symbol| symbol.name).collect()
}

#[derive(Default)]
struct Terms {
    list: Vec<String>,
    seen: HashSet<String>,
}

impl Terms {
    fn add(&mut self, term: &str) {
        let term = term.trim();
        let letters = term.chars().filter(|c| c.is_alphabetic()).count();
        if letters < 2 || term.chars().count() > 48 || self.list.len() >= MOST {
            return;
        }
        if self.seen.insert(term.to_lowercase()) {
            self.list.push(term.to_string());
        }
    }

    /// `src/session_store.rs`: the name people say, with and without its
    /// extension.
    fn file(&mut self, path: &str) {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.add(name.rsplit_once('.').map(|(stem, _)| stem).filter(|s| !s.is_empty()).unwrap_or(name));
        self.add(name);
    }

    /// The names in a word of prose or code. Ordinary words are left out:
    /// the engine knows those.
    fn identifiers(&mut self, word: &str) {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && c != '_');
        if word.contains("://") || word.contains('@') || word.len() > 200 {
            return;
        }
        if let Some((_, name)) = word.rsplit_once('/').filter(|(_, name)| name.contains('.')) {
            return self.file(name);
        }
        for part in word.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))) {
            let part = part.trim_matches(|c: char| !c.is_alphanumeric());
            if named(part) {
                self.add(part);
            }
        }
    }
}

/// Written as only a name is: `snake_case`, `camelCase`, `HTTP2`, `main.rs`.
/// Long mixed strings (hashes, keys) are not names anyone says.
fn named(word: &str) -> bool {
    let inner_upper = word.chars().skip(1).any(char::is_uppercase);
    let joined = word.chars().any(|c| matches!(c, '_' | '.'));
    let digits = word.chars().filter(|c| c.is_ascii_digit()).count();
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    letters >= 2 && digits * 2 <= letters && (inner_upper || joined || digits > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_conversation_the_files_and_their_symbols() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/session_store.rs"), "pub struct Ledger;\npub fn reopen_ledger() {}\n").unwrap();
        let terms = gather(&Sources {
            cwd: dir.path().to_path_buf(),
            files: vec!["src/session_store.rs".into()],
            talk: vec!["Please fix `parse_header()` in src/net/wire.rs, the HttpClient drops it. See https://a.b/C_d 9f8e7d6c5b4a".into()],
            names: vec!["code-reviewer".into()],
        });
        let at = |t: &str| terms.iter().position(|x| x == t).unwrap_or_else(|| panic!("{t} is missing from {terms:?}"));
        assert!(at("parse_header") < at("session_store"), "the conversation comes first");
        for name in ["wire", "wire.rs", "HttpClient", "code-reviewer", "session_store.rs", "Ledger", "reopen_ledger"] {
            at(name);
        }
        for not in ["Please", "fix", "drops", "C_d", "9f8e7d6c5b4a"] {
            assert!(!terms.iter().any(|t| t == not), "{not} is no name: {terms:?}");
        }
    }

    #[test]
    fn a_large_project_stays_within_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let files: Vec<String> = (0..900).map(|n| format!("file_{n}_name.txt")).collect();
        for file in &files {
            std::fs::write(dir.path().join(file), "x").unwrap();
        }
        let terms = gather(&Sources { cwd: dir.path().into(), files, talk: Vec::new(), names: Vec::new() });
        assert!(terms.len() <= MOST && terms.len() >= MOST / 3, "{}", terms.len());
    }
}
