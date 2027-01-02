//! Where Meccha keeps what it notes by itself about a folder: under its own
//! config directory, one place per folder, never among the person's files,
//! where it would be counted, copied and handed on with them.
//!
//! A project's `.meccha` is the person's or their team's: settings, skills,
//! rules, and notes they put there. It is read where it lies, and written to
//! only where git tracks it. What earlier versions noted there by themselves
//! moves over once; nothing is dropped, and what may be somebody else's stays.

use super::{content_hash, episodes, kind_of_rel, notes, Kind};
use crate::config::normalize_path;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Own place → the folder it is about.
static ABOUT: Mutex<Option<HashMap<PathBuf, PathBuf>>> = Mutex::new(None);
/// Folder → where its memory is written, settled once per process.
static ROOTS: Mutex<Option<HashMap<PathBuf, PathBuf>>> = Mutex::new(None);

/// Everything Meccha wrote into a project's `.meccha` by itself. Worktrees
/// of teams stay in the repository they belong to.
pub(super) const NOTED: [&str; 8] = ["memory", "memory.local", "research", "cache", "agent-memory", "talk", "track.jsonl", "lessons.jsonl.migrated"];

/// Meccha's own place for the folder `cwd`.
pub fn dir(cwd: &Path) -> PathBuf {
    let cwd = normalize_path(cwd);
    // Tests never touch the config of whoever runs them.
    let config = if cfg!(test) { cwd.join(".meccha-test") } else { crate::config::config_dir() };
    // The readable name is shared by `/a/b-c` and `/a/b/c`; the hash is not.
    let own = config.join("projects").join(crate::context::encode_project_dir(&cwd)).join(format!("notes-{}", content_hash(cwd.to_string_lossy().as_bytes())));
    ABOUT.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(own.clone(), cwd);
    own
}

/// The folder the store at `root` is about.
pub fn about(root: &Path) -> Option<PathBuf> {
    if root.parent().is_some_and(|p| p.file_name().is_some_and(|n| n == ".meccha")) {
        return root.parent().and_then(Path::parent).map(Path::to_path_buf);
    }
    ABOUT.lock().unwrap_or_else(|p| p.into_inner()).as_ref()?.get(root.parent()?).cloned()
}

/// Where the harness's own bookkeeping of the store at `root` goes: beside
/// the notes, except in a store that is the project's.
pub fn books(root: &Path) -> PathBuf {
    match (about(root), root.file_name()) {
        (Some(cwd), Some(name)) => dir(&cwd).join(name),
        _ => root.to_path_buf(),
    }
}

/// Where memory of `cwd` is written.
pub fn memory(cwd: &Path) -> PathBuf {
    // Never in the project, where it would stay.
    if crate::incognito::on() {
        return dir(cwd).join("memory");
    }
    let decide = || {
        super::clear::opened(cwd);
        settle(cwd);
        let there = cwd.join(super::PROJECT_DIR);
        let shared = there.is_dir() && tracked(cwd).is_some_and(|files| files.iter().any(|f| f.starts_with(&there)));
        if shared { there } else { dir(cwd).join("memory") }
    };
    if cfg!(test) {
        return decide();
    }
    ROOTS.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).entry(cwd.to_path_buf()).or_insert_with(decide).clone()
}

/// Every place memory of `cwd` is read from: where it is written, then the
/// other one when it is there.
pub fn stores(cwd: &Path) -> Vec<PathBuf> {
    let first = memory(cwd);
    let others = [cwd.join(super::PROJECT_DIR), dir(cwd).join("memory")];
    let rest: Vec<PathBuf> = others.into_iter().filter(|p| *p != first && p.is_dir()).collect();
    std::iter::once(first).chain(rest).collect()
}

/// `name` in Meccha's own place, or in `.meccha` where only that is there.
pub fn place(cwd: &Path, name: &str) -> PathBuf {
    if crate::incognito::on() {
        return dir(cwd).join(name);
    }
    memory(cwd);
    let (own, there) = (dir(cwd).join(name), cwd.join(".meccha").join(name));
    if !own.exists() && there.exists() { there } else { own }
}

/// What agents write themselves in Meccha's own place for `cwd`.
pub fn written(cwd: &Path) -> [PathBuf; 3] {
    ["memory", "memory.local", "agent-memory"].map(|name| dir(cwd).join(name))
}

/// Whether `text` (a command) names a memory store of a project.
pub fn named_in(text: &str) -> bool {
    text.contains(super::PROJECT_DIR) || text.contains("/notes-") && text.contains("/memory")
}

/// The files under `.meccha` that git tracks; none outside git, `None` when
/// git cannot say.
pub(super) fn tracked(cwd: &Path) -> Option<HashSet<PathBuf>> {
    if !crate::security::gitcfg::in_repository(cwd) {
        return Some(HashSet::new());
    }
    let out = crate::security::gitcfg::command(cwd).args(["ls-files", "-z", "--", ".meccha"]).stdin(std::process::Stdio::null()).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).split('\0').filter(|f| !f.is_empty()).map(|f| cwd.join(f)).collect())
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    walkdir::WalkDir::new(dir).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| e.into_path())
}

/// Whether sessions of this user wrote the notes in `there`: the log of one
/// of them names a session this config knows. Else they came with the folder.
fn ours(there: &Path, own: &Path) -> bool {
    let sessions = own.parent().unwrap_or(own);
    let known = |log: PathBuf| log.file_stem().and_then(|s| s.to_str()).is_some_and(|id| sessions.join(format!("{id}.jsonl")).is_file() || sessions.join(format!("{id}.files")).is_dir());
    files(&there.join("memory/episodes")).any(known)
}

/// Whether Meccha wrote this file of the store `name`, which a person could
/// have put there as well.
fn wrote(events: &[episodes::Event], name: &str, rel: &str, path: &Path) -> bool {
    let named = format!("{name}/{rel}");
    let text = super::read(path).unwrap_or_default();
    notes::parse_frontmatter(&text).0.iter().any(|(k, _)| k == "updated") || rel == "notes/feedback.md" || events.iter().any(|e| e.text.contains(&named) || e.data.to_string().contains(&named))
}

/// What Meccha itself noted in `<cwd>/.meccha`, where `own` is its own place
/// for that folder, and what stays there, with the reason.
pub(super) fn noted_there(cwd: &Path, own: &Path) -> (Vec<PathBuf>, Vec<(PathBuf, &'static str)>) {
    let there = cwd.join(".meccha");
    if !there.symlink_metadata().is_ok_and(|m| m.is_dir()) || !NOTED.iter().any(|name| there.join(name).exists()) {
        return Default::default();
    }
    let all: Vec<(&str, PathBuf)> = NOTED.iter().flat_map(|name| files(&there.join(name)).map(move |path| (*name, path))).collect();
    let stays = |why: &'static str| all.iter().map(|(_, path)| (path.clone(), why)).collect::<Vec<_>>();
    if !ours(&there, own) {
        return (Vec::new(), stays("it came with the folder, not from Meccha here"));
    }
    let Some(shared) = tracked(cwd) else { return (Vec::new(), stays("git does not say whether others share it")) };
    let events = episodes::read_all(&there.join("memory"));
    let (mut gone, mut left) = (Vec::new(), Vec::new());
    for (name, path) in all {
        let rel = path.strip_prefix(there.join(name)).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        let anyone = name.starts_with("memory") && matches!(kind_of_rel(&rel), Kind::Index | Kind::Note | Kind::Other);
        if shared.contains(&path) {
            left.push((path, "it is shared with others through git"));
        } else if anyone && !wrote(&events, name, &rel, &path) {
            left.push((path, "it cannot be told whether you or Meccha wrote it"));
        } else {
            gone.push(path);
        }
    }
    (gone, left)
}

/// Bring over what Meccha itself noted in `<cwd>/.meccha`.
fn settle(cwd: &Path) {
    let there = cwd.join(".meccha");
    if !there.symlink_metadata().is_ok_and(|m| m.is_dir()) || !NOTED.iter().any(|name| there.join(name).exists()) {
        return;
    }
    let own = dir(cwd);
    if !ours(&there, &own) {
        return;
    }
    let (Some(theirs), Ok(_lock)) = (tracked(cwd), crate::config::lock_beside(&own.join("moved"))) else { return };
    let events = episodes::read_all(&there.join("memory"));
    for name in NOTED {
        let from = there.join(name);
        let store = name.starts_with("memory");
        // A store the team commits is the team's; only the logs leave it.
        let shared = store && theirs.iter().any(|f| f.starts_with(&from));
        for path in files(&from).filter(|p| !theirs.contains(p)).collect::<Vec<_>>() {
            let rel = path.strip_prefix(&from).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let kind = kind_of_rel(&rel);
            let books = matches!(kind, Kind::Episode | Kind::Internal);
            if store && !books && (shared || matches!(kind, Kind::Index | Kind::Note | Kind::Other) && !wrote(&events, name, &rel, &path)) {
                continue;
            }
            // `join("")` would put a slash behind a plain file's name.
            let to = if rel.is_empty() { own.join(name) } else { own.join(name).join(&rel) };
            let _ = bring(&path, &to);
        }
        let folders: Vec<PathBuf> = walkdir::WalkDir::new(&from).contents_first(true).into_iter().flatten().filter(|e| e.file_type().is_dir()).map(|e| e.into_path()).collect();
        for folder in folders {
            let _ = std::fs::remove_dir(folder);
        }
    }
    let _ = std::fs::remove_dir(&there);
}

/// Move one file. Where there is one already, a log gets the lines it lacks
/// and anything else is kept beside it under a free name.
pub(crate) fn bring(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut to = to.to_path_buf();
    if to.exists() {
        let (old, new) = (std::fs::read(from)?, std::fs::read(&to)?);
        let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if old == new {
            return std::fs::remove_file(from);
        }
        if name.ends_with(".jsonl") || name == "INDEX.md" {
            let (old, new) = (String::from_utf8_lossy(&old).into_owned(), String::from_utf8_lossy(&new).into_owned());
            let have: HashSet<&str> = new.lines().collect();
            let mut add: String = old.lines().filter(|l| !have.contains(l)).map(|l| format!("{l}\n")).collect();
            if !new.is_empty() && !new.ends_with('\n') {
                add.insert(0, '\n');
            }
            use std::io::Write as _;
            std::fs::OpenOptions::new().append(true).open(&to)?.write_all(add.as_bytes())?;
            return std::fs::remove_file(from);
        }
        let (stem, end) = name.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(s, e)| (s.to_string(), format!(".{e}"))).unwrap_or((name.clone(), String::new()));
        to = (2..).map(|n| to.with_file_name(format!("{stem}-{n}{end}"))).find(|p| !p.exists()).unwrap_or(to);
    }
    if std::fs::rename(from, &to).is_ok() {
        return Ok(());
    }
    // Another disk: copied, and only then removed.
    let size = std::fs::copy(from, &to)?;
    if size != std::fs::metadata(from)?.len() {
        return Err(std::io::Error::other("copied in part"));
    }
    std::fs::remove_file(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn event(id: &str, kind: &str, text: &str) -> String {
        format!("{}\n", serde_json::json!({"id": id, "ts": "2026-12-01T10:00:00Z", "session": "s1", "kind": kind, "text": text}))
    }

    #[test]
    fn what_meccha_noted_moves_out_of_the_folder_and_nothing_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let there = cwd.join(".meccha");
        write(&there.join("memory/episodes/2026-12/s1.jsonl"), &(event("s1-1", "user", "tidy up") + &event("s1-2", "edit", "edited .meccha/memory/INDEX.md")));
        write(&there.join("memory/INDEX.md"), "- port 8080\n");
        write(&there.join("memory/notes/port.md"), "---\nupdated: 2026-12-01\n---\nThe port is 8080.\n");
        write(&there.join("memory/claims.jsonl"), "{\"key\":\"port\",\"value\":\"8080\"}\n");
        write(&there.join("memory/by-hand.md"), "I wrote this myself.\n");
        write(&there.join("research/pages/a.json"), "{}");
        write(&there.join("settings.json"), "{}");
        // Not known to this config: somebody else's, left alone and read.
        assert_eq!(stores(cwd), [super::dir(cwd).join("memory"), there.join("memory")]);
        assert!(there.join("memory/INDEX.md").exists() && episodes::read_all(&there.join("memory")).len() == 2);
        // Known: what Meccha wrote goes, what the person put there stays.
        let own = super::dir(cwd);
        write(&own.parent().unwrap().join("s1.jsonl"), "{}\n");
        write(&own.join("memory/claims.jsonl"), "{\"key\":\"host\",\"value\":\"alpha\"}\n");
        write(&own.join("memory/notes/port.md"), "The port is 9090.\n");
        assert_eq!(memory(cwd), own.join("memory"));
        let left: Vec<String> = files(&there).map(|p| p.strip_prefix(&there).unwrap().display().to_string()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        assert_eq!(left, ["memory/by-hand.md", "settings.json"]);
        assert_eq!(super::super::registers::claims(&own.join("memory")).len(), 2);
        assert!(own.join("memory/notes/port-2.md").exists() && own.join("memory/INDEX.md").exists() && own.join("research/pages/a.json").exists());
        assert_eq!(episodes::read_all(&own.join("memory")).len(), 2);
        assert_eq!(about(&own.join("memory")).unwrap(), cwd);
        // Without anything of theirs the folder itself goes.
        std::fs::remove_file(there.join("memory/by-hand.md")).unwrap();
        std::fs::remove_file(there.join("settings.json")).unwrap();
        write(&there.join("memory/episodes/2026-12/s1.jsonl"), &event("s1-3", "user", "again"));
        memory(cwd);
        assert!(!there.exists() && episodes::read_all(&own.join("memory")).len() == 3);
    }

    #[test]
    fn a_store_the_team_commits_stays_theirs_and_is_written_to() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(cwd).args(args).output().is_ok_and(|o| o.status.success());
        if !git(&["init", "-q"]) {
            return;
        }
        write(&cwd.join(".meccha/memory/INDEX.md"), "- the team's\n");
        git(&["add", "-f", ".meccha"]);
        write(&cwd.join(".meccha/memory/episodes/2026-12/s1.jsonl"), &event("s1-1", "user", "hello"));
        let own = super::dir(cwd);
        write(&own.parent().unwrap().join("s1.jsonl"), "{}\n");
        let root = memory(cwd);
        assert_eq!(root, cwd.join(".meccha/memory"));
        assert!(root.join("INDEX.md").exists() && !root.join("episodes").exists());
        // The log is Meccha's, and still found from the team's store.
        assert_eq!(books(&root), own.join("memory"));
        assert_eq!(episodes::read_all(&root).len(), 1);
    }
}
