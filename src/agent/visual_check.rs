//! The independent look at a result before a person receives it.
//!
//! The maker is a poor judge of its own match. When a turn changes something
//! a person looks at, reads or hears (a page, an image, a 3D model, a video,
//! a sound, a document), a fresh critic opens the result the way the person
//! will, holds it against real examples, and reports the differences that
//! matter. The findings go back to the maker to fix; nothing is shown to the
//! person as done while the maker already knows it falls short.

use crate::provider::{Block, Message};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The extensions of results a person looks at.
pub(crate) fn is_deliverable(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "html" | "htm" | "svg" | "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
                | "glb" | "gltf" | "obj" | "fbx" | "usdz" | "stl" | "ply" | "blend"
                | "mp4" | "webm" | "mov"
                | "wav" | "mp3" | "ogg" | "flac" | "m4a"
                | "pdf" | "docx" | "pptx" | "xlsx"
        )
    )
}

/// The result files among changed paths: real files a person can look at,
/// outside dependency and build-cache folders, at most twelve. Those the
/// answer names come first: beside them lie pictures somebody took to check.
pub(crate) fn deliverables(paths: &[PathBuf], answer: &str) -> Vec<PathBuf> {
    let skipped = |p: &Path| {
        p.components().any(|c| {
            matches!(
                c.as_os_str().to_str(),
                Some("node_modules" | "vendor" | ".git" | "target" | ".next" | ".cache" | "__pycache__" | ".venv" | ".meccha")
            )
        })
    };
    let mut out: Vec<PathBuf> = paths
        .iter()
        .filter(|p| p.is_file() && is_deliverable(p) && !skipped(p))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out.sort_by_key(|p| !p.file_name().is_some_and(|name| answer.contains(&*name.to_string_lossy())));
    out.truncate(12);
    out
}

/// What the person said, as the critic gets it: the last things first when
/// there is no room for all, for those are what an earlier result lacked.
pub(crate) fn words(said: &[String], prompt: &str) -> String {
    const ROOM: usize = 6_000;
    let mut room = ROOM;
    let mut out: Vec<String> = Vec::new();
    for one in said.iter().rev().map(|one| one.trim()).filter(|one| !one.is_empty()).take(12) {
        let part: String = one.chars().take(room.min(3_000)).collect();
        room -= part.chars().count();
        out.push(part);
        if room < 100 {
            break;
        }
    }
    out.reverse();
    match out.len() {
        0 => prompt.chars().take(ROOM).collect(),
        1 => out.remove(0),
        _ => format!("(what they said, first to last; a later word counts over an earlier one, and some may be about other work)\n- {}", out.join("\n- ")),
    }
}

/// Which of the files that changed on disk are this turn's own work. A
/// screenshot taken to look, a browser's picture store, something the person
/// saves meanwhile: none of these is a result.
pub(crate) struct Own {
    /// What the turn told its tools, and its answer.
    said: String,
    /// It ran a command in a project folder. What that wrote is its own
    /// without being named; in the home folder every program writes.
    commands: bool,
    /// In the home folder, where what lies deep is looked at only by name:
    /// the answer, and the calls that can make a file, commands apart.
    home: bool,
    answer: String,
    ran: Vec<String>,
    told: Vec<String>,
}

/// Calls that make no result: they look, or leave a picture they took to look.
const LOOKS: &[&str] = &["Read", "Glob", "Grep", "CodeMap", "Lsp", "LookUp", "WebSearch", "WebFetch", "Browser", "Computer"];
/// Programs that show a file. Whoever writes it then is somebody else.
const SHOWS: &[&str] = &["open", "xdg-open", "start", "explorer", "cygstart", "gio"];

impl Own {
    pub fn of(turn: &[Message], answer: &str, home: bool) -> Own {
        let mut own = Own { said: answer.to_string(), commands: false, home, answer: answer.to_string(), ran: Vec::new(), told: Vec::new() };
        for block in turn.iter().flat_map(|m| &m.content) {
            let Block::ToolUse { name, input, .. } = block else { continue };
            own.said.push('\n');
            own.said.push_str(&input.to_string());
            let command = input.get("command").and_then(Value::as_str).unwrap_or("");
            let runs = name == "Bash" && !crate::shell::is_read_only(command);
            own.commands |= !home && runs;
            if home && runs {
                own.ran.push(command.to_string());
            } else if home && name != "Bash" && !LOOKS.contains(&name.as_str()) {
                texts(input, &mut own.told);
            }
        }
        own
    }

    /// What this turn made, of all that changed since it began.
    pub fn results(&self, cwd: &Path, since: SystemTime) -> Vec<PathBuf> {
        let mut out = crate::last_word::changed(cwd, since);
        out.retain(|path| self.made(path));
        if self.home {
            out.extend(self.named(cwd, since));
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|path| seen.insert(crate::security::paths::resolve_real(path)));
        out
    }

    /// The home folder is not gone through: what the turn's own commands and
    /// calls name is looked at, wherever it lies. Next to that counts what
    /// the answer names in a folder they worked in, and all in a folder that
    /// came with them.
    fn named(&self, cwd: &Path, since: SystemTime) -> Vec<PathBuf> {
        let until = Instant::now() + crate::around::LONGEST;
        let changed = |path: &Path| std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t >= since));
        let new = |path: &Path| std::fs::metadata(path).is_ok_and(|m| m.created().is_ok_and(|t| t >= since));
        let mut places: Vec<PathBuf> = Vec::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        for text in &self.told {
            places.extend(paths_in(text, cwd));
        }
        // The last ones first: they are what the result came from.
        for command in self.ran.iter().rev() {
            if Instant::now() > until {
                break;
            }
            for step in crate::shell::reach::reach(command, cwd).steps {
                dirs.extend(step.dirs.paths.iter().cloned());
                let looks = step.certain().is_some_and(|words| crate::shell::is_read_only(&crate::shell::quoted(&words)));
                if looks || SHOWS.contains(&step.program.as_str()) {
                    continue;
                }
                // A word that is not known before it runs names nothing.
                let mut texts: Vec<String> = step.words.iter().flatten().map(|v| v.plain()).chain(step.code.clone()).collect();
                texts.retain(|text| !text.contains(char::REPLACEMENT_CHARACTER));
                for dir in &step.dirs.paths {
                    places.extend(texts.iter().flat_map(|text| paths_in(text, dir)));
                }
                let writes = step.touches().into_iter().filter(|(act, _)| *act == crate::shell::reach::Act::Write);
                places.extend(writes.flat_map(|(_, place)| place.paths));
            }
        }
        let mut out: Vec<PathBuf> = Vec::new();
        for place in places {
            if place.is_dir() {
                dirs.push(place);
            } else if is_deliverable(&place) && changed(&place) {
                out.push(place);
            }
        }
        dirs.sort();
        dirs.dedup();
        dirs.retain(|dir| !crate::config::is_home_or_above(dir));
        for path in paths_in(&self.answer, cwd).into_iter().filter(|p| is_deliverable(p)) {
            let name = path.file_name().unwrap_or_default().to_os_string();
            out.extend(dirs.iter().map(|dir| dir.join(&name)).filter(|p| changed(p)));
            // A program may keep the place to itself: then the file is new.
            if path.is_file() && new(&path) {
                out.push(path);
            }
        }
        for dir in dirs.iter().filter(|dir| new(dir)) {
            out.extend(crate::around::look(dir, 4, 5_000).map(|e| e.into_path()).filter(|p| is_deliverable(p) && changed(p)));
        }
        out
    }

    /// Whether there is anything to look for on the disk.
    pub fn any(&self) -> bool {
        self.commands || !self.ran.is_empty() || self.said.contains('.')
    }

    pub fn made(&self, path: &Path) -> bool {
        self.commands || path.file_name().and_then(|n| n.to_str()).is_some_and(|name| self.said.contains(name))
    }
}

/// Every text in a call's input.
fn texts(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(all) => all.iter().for_each(|v| texts(v, out)),
        Value::Object(all) => all.values().for_each(|v| texts(v, out)),
        _ => {}
    }
}

/// What in `text` may be a path, from `dir`: between quotes, brackets and
/// the like with its spaces, and word by word.
fn paths_in(text: &str, dir: &Path) -> Vec<PathBuf> {
    let ends = |c: char| "\"'`\n\r=(),;|&<>[]{}*".contains(c);
    let mut parts: Vec<&str> = text.split(ends).chain(text.split(|c: char| ends(c) || c.is_whitespace())).map(|p| p.trim().trim_end_matches(['.', ':', '!', '?'])).collect();
    parts.retain(|p| !p.is_empty() && p.len() < 1_000 && !p.starts_with('-') && !p.contains("://"));
    parts.sort_unstable();
    parts.dedup();
    parts.into_iter().map(|p| crate::config::resolve_user_path(p, dir)).collect()
}

/// The check a fresh critic runs on a finished visual result.
pub(crate) struct VisualJob {
    pub request: String,
    pub files: Vec<PathBuf>,
    pub examples: Vec<PathBuf>,
    /// How long it may take.
    pub time: Duration,
}

impl VisualJob {
    pub fn new(request: &str, files: Vec<PathBuf>, examples: Vec<PathBuf>, time: Duration) -> VisualJob {
        VisualJob { request: request.to_string(), files, examples, time }
    }

    /// The critic's brief. It gets the request, where the result is and the
    /// real examples, never the maker's opinion of its own work.
    fn prompt(&self, cwd: &Path) -> String {
        let rel = |p: &Path| crate::tools::fs_tools::rel_display(cwd, p);
        let mut files = String::new();
        for file in &self.files {
            files.push_str(&format!("- {}\n", rel(file)));
        }
        let mut examples = String::new();
        for example in self.examples.iter().take(8) {
            examples.push_str(&format!("- {}\n", example.display()));
        }
        if examples.is_empty() {
            examples.push_str("- none held; find at least one real example of the same kind yourself\n");
        }
        format!(
            "A result was just made for this request, and the maker is about to hand it to the person. Judge it before they see it.\n\nThe request, in the person's own words:\n<request>\n{}\n</request>\n\nThe result a person opens or looks at (what this turn made or changed):\n{}\n"
            , self.request.chars().take(7_000).collect::<String>(), files
        ) + &format!(
            "Real examples to hold it against (already found for this work; find one yourself too, in case these are the wrong ones):\n{}\nOpen the result the way the person will: for a page, start a local server if it needs one and use Browser to open and screenshot it; for an image, Read it; for a sound, play it; for a document, open it the way the person's program shows it; for another kind, use the program that shows or runs it. Open the real examples too. Look closely at the main thing first, then run or use it the way the person will. Put it beside the real thing at the same size, measure the differences with Compare, and report the differences that matter, biggest first, at most five. What the person would neither notice nor miss is none. For each: what the real thing has, what this result has (with numbers where you can measure), and the change that closes it. If the whole approach cannot reach the result, say that first and name the right one. If you would not be able to tell the result from the real thing, or it fully does what was asked, reply exactly 'No difference that matters'. What the person gave for the work (a program, a text, a form) is as they want it: how good that is, is no finding; judge what was made with it. Do not change the result.\n\nThe person waits for this: you have about {}. Look first at what the request turns on, whether all of it is there and can be seen, and at the rest in the time that is left. As soon as you know what matters, report.\n",
            examples,
            crate::clock::say(self.time)
        )
    }

    /// The Agent call that runs it: a fresh critic, read-only on the result.
    pub fn call(&self, cwd: &Path) -> Value {
        json!({
            "description": "Check the result before delivery",
            "prompt": self.prompt(cwd),
            "subagent_type": "critic",
        })
    }
}

/// The findings in a critic's report; `None` when the result holds. Bounded:
/// the maker acts on a short list, and a long report invites triage.
pub(crate) fn findings(report: &str) -> Option<String> {
    let report = report.trim();
    if report.is_empty() || report.to_ascii_lowercase().contains("no difference that matters") {
        return None;
    }
    if report.chars().count() <= 2_500 {
        return Some(report.to_string());
    }
    let head: String = report.chars().take(2_500).collect();
    Some(format!("{head}\n[… the rest of the report was left out]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_visual_results_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let p = dir.path().join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, "x").unwrap();
            p
        };
        let page = make("index.html");
        let shot = make("out/shot.png");
        let model = make("out/scene.glb");
        let clip = make("out/demo.mp4");
        let sound = make("out/theme.wav");
        let code = make("src/main.js");
        let dep = make("node_modules/lib/build/lib.js");
        let lib = make("vendor/lib.png");
        let got = deliverables(&[page.clone(), shot.clone(), model.clone(), clip.clone(), sound.clone(), code, dep, lib], "");
        assert_eq!(got, [page, clip.clone(), model, shot.clone(), sound].into_iter().map(|p: PathBuf| p).collect::<Vec<_>>());
        // What the answer names stands before what was left by a check.
        let frames: Vec<PathBuf> = (10..40).map(|n| make(&format!("a/frame-{n}.jpg"))).chain([shot.clone(), clip.clone()]).collect();
        let got = deliverables(&frames, "The film is out/demo.mp4, with a picture (shot.png).");
        assert_eq!((got.len(), &got[..2]), (12, &[clip, shot][..]));
    }

    #[test]
    fn the_critic_hears_what_the_person_said_later() {
        let said = |all: &[&str]| words(&all.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "the prompt");
        assert_eq!((said(&[]).as_str(), said(&["Make a film."]).as_str()), ("the prompt", "Make a film."));
        let two = said(&["Make a film.", "(steering) One for each, and show the program."]);
        assert!(two.contains("- Make a film.\n- (steering) One for each") && two.contains("later word counts"), "{two}");
        // A long first request does not push out the correction.
        let long = "x".repeat(9_000);
        let all = said(&[&long, &long, "No slides."]);
        assert!(all.ends_with("- No slides.") && all.chars().count() < 6_300, "{}", all.chars().count());
    }

    #[test]
    fn only_what_the_turn_made_is_a_result() {
        let call = |name: &str, input: Value| Message { role: "assistant".into(), content: vec![Block::ToolUse { id: "1".into(), name: name.into(), input }], said: None };
        let shot = Path::new("/home/a/Pictures/shot_12.png");
        // A program was opened and looked at: no result, wherever it was.
        for home in [true, false] {
            let turn = [call("mcp__desk__open", json!({"app": "chrome"})), call("mcp__desk__screenshot", json!({}))];
            assert!(!Own::of(&turn, "Done. Chrome is open.", home).made(shot), "home: {home}");
            assert!(!Own::of(&[call("Bash", json!({"command": "ls -la"}))], "There are 3 files.", home).made(shot));
        }
        // A command's own output: in a project always, at home when named.
        let made = [call("Bash", json!({"command": "python render.py"}))];
        assert!(Own::of(&made, "Done.", false).made(shot) && !Own::of(&made, "Done.", true).made(shot));
        assert!(Own::of(&made, "It is saved as Pictures/shot_12.png.", true).made(shot));
        assert!(Own::of(&[call("mcp__blender__run", json!({"code": "render('shot_12.png')"}))], "Done.", true).made(shot));
        assert!(!Own::of(&[], "Hello", true).any());
    }

    #[test]
    fn a_clean_critic_says_nothing_and_a_finding_is_kept_short() {
        assert_eq!(findings("No difference that matters"), None);
        assert_eq!(findings("  no difference that matters. "), None);
        assert_eq!(findings("  "), None);
        let short = findings("The main object floats above the floor; a real example sits on it with a contact shadow.").unwrap();
        assert!(short.contains("floats above"));
        let long = findings(&"x".repeat(3_000)).unwrap();
        assert!(long.contains("was left out") && long.chars().count() < 2_600);
    }

    #[test]
    fn deep_in_a_home_folder_the_turns_own_results_are_found_and_nobody_elses() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        crate::config::stands_for_home(home);
        let write = |rel: &str| {
            std::fs::create_dir_all(home.join(rel).parent().unwrap()).unwrap();
            std::fs::write(home.join(rel), "x").unwrap();
        };
        write("Desktop/out/before.txt");
        write("Desktop/my plans/before.txt");
        let since = SystemTime::now();
        // A disk that keeps whole hundredths of a second must not blur it.
        std::thread::sleep(std::time::Duration::from_millis(50));
        for own in ["Desktop/out/plan.png", "Desktop/out/second.png", "Desktop/my plans/a b.pdf", "work/deck/slides.html"] {
            write(own);
        }
        for others in ["Desktop/out/theirs.png", "Documents/letter.pdf", "Pictures/shot.png"] {
            write(others);
        }
        let bash = |command: &str| Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: "Bash".into(), input: json!({"command": command}) }]);
        let call = |name: &str, input: Value| Message::assistant_blocks(vec![Block::ToolUse { id: "t".into(), name: name.into(), input }]);
        let found = |turn: &[Message], answer: &str| -> Vec<String> {
            let mut out: Vec<String> = deliverables(&Own::of(turn, answer, true).results(home, since), "").iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
            out.sort();
            out
        };
        assert_eq!(found(&[bash("python3 draw.py --out=Desktop/out/plan.png")], "Done."), ["plan.png"]);
        assert_eq!(found(&[bash("cd Desktop/out && python3 ../draw.py")], "It is in second.png."), ["second.png"]);
        assert_eq!(found(&[bash("python3 -c \"draw('Desktop/my plans/a b.pdf')\"")], "Done."), ["a b.pdf"]);
        assert_eq!(found(&[call("mcp__draw__save", json!({"to": {"file": "Desktop/out/plan.png"}}))], "Done."), ["plan.png"]);
        // Looked at or opened, and written by somebody else meanwhile.
        assert!(found(&[bash("cat Documents/letter.pdf | wc -c; open Documents/letter.pdf")], "Your letter is open.").is_empty());
        assert!(found(&[call("Read", json!({"file_path": "Pictures/shot.png"}))], "A cat.").is_empty());
        assert!(found(&[bash("open-a-program chrome")], "Chrome is open.").is_empty());
    }

    #[test]
    fn the_critic_gets_the_request_the_result_and_real_examples_only() {
        let dir = tempfile::tempdir().unwrap();
        let job = VisualJob::new("Make a landing page styled after our product", vec![dir.path().join("index.html")], vec![dir.path().join("real.png")], Duration::from_secs(220));
        let call = job.call(dir.path());
        assert_eq!(call["subagent_type"], "critic");
        let prompt = call["prompt"].as_str().unwrap();
        assert!(prompt.contains("Make a landing page styled after our product"), "{prompt}");
        assert!(prompt.contains("- index.html"), "{prompt}");
        assert!(prompt.contains("real.png"), "{prompt}");
        assert!(prompt.contains("No difference that matters"), "{prompt}");
        assert!(prompt.contains("you have about 3m 40s."), "{prompt}");
        assert!(!prompt.to_lowercase().contains("the maker says"), "no opinion from the maker: {prompt}");
    }
}
