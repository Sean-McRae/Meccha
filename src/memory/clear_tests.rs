//! A word is planted in everything Meccha keeps for two folders and for all,
//! one kind is cleared, and the files are searched for it.

use super::*;
use crate::sessions::{append_log_message, append_log_record, SessionMeta, SessionRecord};

struct Home {
    dir: tempfile::TempDir,
    /// The open folder, and another one that is known by its chat.
    cwd: PathBuf,
    other: PathBuf,
    config: PathBuf,
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn chat(project: &Path, cwd: &Path, id: &str) -> PathBuf {
    let log = project.join(format!("{id}.jsonl"));
    std::fs::create_dir_all(project).unwrap();
    let meta = SessionMeta { id: id.into(), cwd: cwd.display().to_string(), created_at: String::new(), updated_at: String::new(), model: "test".into(), title: None, parent_id: None, summary: None, version: String::new() };
    append_log_record(&log, &SessionRecord::Meta { meta }).unwrap();
    append_log_message(&log, &crate::provider::Message::user_text("said in the chat")).unwrap();
    write(log.with_extension("files").join(crate::harness::STATE_FILE), "{\"mission\":{\"facts\":[{\"text\":\"plant-short\"}]}}");
    log
}

fn plant_store(root: &Path) {
    for (rel, text) in [
        ("notes/plant-notes.md", "---\nupdated: 2026-01-01\n---\n# plant-notes\n"),
        ("notes/learnings.md", "- plant-notes\n"),
        ("notes/feedback.md", "- plant-entries (2026-01-01)\n"),
        ("deadends.jsonl", "{\"id\":\"D1\",\"text\":\"plant-entries\"}\n"),
        ("decisions/0001-plant-entries.md", "# plant-entries\n"),
        ("inbox/p.json", "{\"by\":\"plant-entries\"}"),
        ("inbox/skills/one/SKILL.md", "plant-skills"),
        (".usage.json", "{\"notes/plant-notes.md\":[\"2026-01-01\"]}"),
        (".credit.jsonl", "{\"entries\":[\"note:plant-notes@ab\",\"lesson:plant-entries\",\"skill:plant-skills@ab\"],\"checks\":[],\"failed\":[]}\n"),
        ("INDEX.md", "- notes/plant-notes.md: a note\n- decisions/0001-plant-entries.md: decided\n"),
        ("episodes/s.jsonl", "{\"kind\":\"user\",\"text\":\"plant-entries\"}\n{\"kind\":\"edit\",\"text\":\"wrote memory/notes/plant-notes.md\"}\n{\"kind\":\"skill\",\"text\":\"plant-skills\"}\n"),
    ] {
        write(root.join(rel), text);
    }
}

fn plant(place: &Path) {
    plant_store(&place.join("memory"));
    write(place.join("research/page.md"), "plant-notes");
    write(place.join("agent-memory/critic.md"), "plant-notes");
    write(place.join("track.jsonl"), "{\"text\":\"plant-entries\"}\n");
    write(place.join("removed/old/SKILL.md"), "plant-skills");
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = meccha_sys::path::canonicalize(&dir.path()).unwrap();
        let (cwd, other) = (base.join("one"), base.join("two"));
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let config = normalize_path(&cwd).join(".meccha-test");
        plant(&own::dir(&cwd));
        let home = Self { dir, cwd, other, config };
        plant(&home.place(&home.other));
        plant_store(&home.config.join("memory"));
        write(home.config.join("memory/fieldnotes/tides/moon.md"), "plant-notes");
        write(home.config.join(DIGESTS).join("d.md"), "plant-entries plant-notes plant-skills");
        write(crate::autonomy::calibration::path(&home.config), "{\"goal\":\"plant-brains\"}\n");
        write(home.config.join("skills/made/SKILL.md"), "---\nname: made\nderived_from: [ep:1]\nadopted: 2026-01-01\n---\nplant-skills\n");
        write(home.config.join("skills/own/SKILL.md"), "---\nname: own\n---\nplant-own\n");
        write(home.config.join("MECCHA.md"), "plant-own");
        for cwd in [&home.cwd, &home.other] {
            brain::begin(&brain::root(&home.config), &format!("plant-brains {}", cwd.file_name().unwrap().to_string_lossy()), "a goal", "main", cwd).unwrap();
            chat(&home.project(cwd), cwd, &format!("chat-{}", cwd.file_name().unwrap().to_string_lossy()));
        }
        home
    }

    fn project(&self, cwd: &Path) -> PathBuf {
        self.config.join("projects").join(crate::context::encode_project_dir(&normalize_path(cwd)))
    }

    fn place(&self, cwd: &Path) -> PathBuf {
        self.project(cwd).join(format!("notes-{}", entries::folder_key(cwd)))
    }

    /// The files that have a word, in what they say or are called.
    fn with(&self, root: &Path, word: &str) -> Vec<PathBuf> {
        // A lock beside a file says nothing and comes whenever it is read.
        let says = |path: &PathBuf| path.extension().is_none_or(|end| end != "lock") && (path.to_string_lossy().contains(word) || std::fs::read_to_string(path).is_ok_and(|text| text.contains(word)));
        let mut found: Vec<_> = files(root).into_iter().filter(says).collect();
        found.sort();
        found
    }

    fn all(&self, word: &str) -> Vec<PathBuf> {
        self.with(self.dir.path(), word)
    }

    fn clear(&self, line: &str) -> Done {
        run(&self.config, &self.cwd, &Wish::of(line).unwrap(), None).unwrap()
    }
}

const WORDS_OF: [(What, &str); 5] = [(What::Entries, "plant-entries"), (What::Notes, "plant-notes"), (What::Brains, "plant-brains"), (What::Skills, "plant-skills"), (What::Short, "plant-short")];

#[test]
fn each_kind_goes_whole_and_leaves_the_others_whole() {
    for (kind, word) in WORDS_OF {
        let home = Home::new();
        // The summaries of days tell of all, and the log of the work is of
        // the entries.
        let digests = |path: &PathBuf| !path.starts_with(home.config.join(DIGESTS)) && !path.components().any(|part| part.as_os_str() == "episodes");
        let before: Vec<_> = WORDS_OF.iter().map(|(_, word)| home.all(word).into_iter().filter(digests).collect::<Vec<_>>()).collect();
        assert!(before.iter().all(|files| files.len() > 1), "{before:?}");
        let done = home.clear(kind.name());
        assert_eq!(home.all(word), Vec::<PathBuf>::new(), "{kind:?}");
        assert!(done.left.is_empty() && done.said().starts_with("Cleared: "), "{} {:?}", done.said(), done.left);
        for ((other, word), before) in WORDS_OF.iter().zip(&before).filter(|((other, _), _)| *other != kind) {
            let left = home.all(word).into_iter().filter(digests).collect::<Vec<_>>();
            assert_eq!(&left, before, "{other:?} when {kind:?} goes");
        }
        assert_eq!(home.all("plant-own").len(), 2);
        // The chats stay to be read.
        assert_eq!(home.all("said in the chat").len(), 2);
    }
}

#[test]
fn everything_goes_and_one_folder_leaves_the_others() {
    let home = Home::new();
    let elsewhere = |word: &str| [home.place(&home.other), home.config.join("memory"), home.config.join("skills")].iter().flat_map(|root| home.with(root, word)).collect::<Vec<_>>();
    let before: Vec<_> = WORDS_OF.iter().map(|(_, word)| elsewhere(word)).collect();
    let seen = look(&home.config, &home.cwd, None);
    assert_eq!((seen["all"]["brains"].as_u64(), seen["here"]["brains"].as_u64()), (Some(2), Some(1)), "{seen}");
    assert_eq!((seen["all"]["skills"].as_u64(), seen["all"]["chats"].as_u64(), seen["here"]["chats"].as_u64()), (Some(1), Some(2), Some(1)), "{seen}");
    // Of the skills that hold everywhere, those Meccha wrote are remembered.
    let known = entries::collect(&home.config, &entries::folders(&home.config, &home.cwd, false));
    assert_eq!(known.iter().filter(|e| e.kind == "skill").map(|e| (e.about.as_str(), e.everywhere)).collect::<Vec<_>>(), [("made", true)]);
    let done = home.clear("all here");
    for ((kind, word), before) in WORDS_OF.iter().zip(&before) {
        assert_eq!(home.with(&own::dir(&home.cwd), word), Vec::<PathBuf>::new(), "{kind:?}");
        assert_eq!(&elsewhere(word), before, "{kind:?}");
    }
    assert_eq!((done.gone.brains, done.gone.chats), (1, 1), "{done:?}");
    assert!(sessions::just_cleared(&home.project(&home.cwd).join("chat-one.jsonl")) && !sessions::just_cleared(&home.project(&home.other).join("chat-two.jsonl")));

    home.clear("everything");
    for (kind, word) in WORDS_OF {
        assert_eq!(home.all(word), Vec::<PathBuf>::new(), "{kind:?}");
    }
    assert_eq!((home.all("plant-own").len(), home.clear("all").said()), (2, "There was nothing to clear.".to_string()));
}

#[test]
fn work_that_was_under_way_does_not_write_the_cleared_kind_back() {
    let home = Home::new();
    let work = begins(&home.config);
    let (note, other) = (own::dir(&home.cwd).join("memory/notes/late.md"), home.place(&home.other).join("memory/notes/late.md"));
    let entry = own::dir(&home.cwd).join("memory/deadends.jsonl");
    home.clear("notes here");
    assert!(crate::memory::write_atomic(&note, "old").is_err() && !note.exists());
    assert!(barred(&entry).is_ok() && barred(&other).is_ok());
    // What the person does by hand is theirs, and new work writes again.
    assert!({ let _hand = by_hand(); barred(&note) }.is_ok());
    assert!(barred(&note).is_err());
    drop(work);
    let _next = begins(&home.config);
    assert!(barred(&note).is_ok());
}

#[test]
fn a_chat_with_a_turn_in_it_begins_afresh_when_that_is_over() {
    let home = Home::new();
    let log = home.project(&home.cwd).join("chat-one.jsonl");
    let turn = held::Working::begin(&log).unwrap();
    let done = run(&home.config, &home.cwd, &Wish::of("chat").unwrap(), Some(&log)).unwrap();
    assert!(done.left.len() == 1 && done.left[0].later && done.said().contains("begins afresh when its turn is over"), "{done:?}");
    assert!(waits(&log.with_extension("files")) && !sessions::just_cleared(&log));
    drop(turn);
    assert!(afresh(&log).is_empty() && !waits(&log.with_extension("files")) && sessions::just_cleared(&log));
}

#[test]
fn what_is_meant_is_read_from_words() {
    let wish = Wish::of("notes brain \"Harbour site\" brain:tides-1a2b here").unwrap();
    assert_eq!((wish.names(), wish.here), (vec!["notes".to_string(), "brain:Harbour site".into(), "brain:tides-1a2b".into()], true));
    assert_eq!(Wish::of("long").unwrap().kinds.len(), 4);
    assert!(Wish::of("notes everythin").is_err() && Wish::of("here").unwrap().is_empty());
    // A brain nobody knows: nothing goes, also not what stood beside it.
    let home = Home::new();
    let before = home.all("plant-notes");
    assert!(run(&home.config, &home.cwd, &Wish::of("notes brain nobody").unwrap(), None).is_err());
    assert_eq!(home.all("plant-notes"), before);
    let done = home.clear("brain \"plant-brains two\"");
    assert_eq!((done.gone.brains, home.all("plant-brains two").len(), home.all("plant-brains one").len()), (1, 0, 1));
}
