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
/// outside dependency and build-cache folders, at most six.
pub(crate) fn deliverables(paths: &[PathBuf]) -> Vec<PathBuf> {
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
    out.truncate(6);
    out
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
}

impl Own {
    pub fn of(turn: &[Message], answer: &str, home: bool) -> Own {
        let mut own = Own { said: answer.to_string(), commands: false };
        for block in turn.iter().flat_map(|m| &m.content) {
            let Block::ToolUse { name, input, .. } = block else { continue };
            own.said.push('\n');
            own.said.push_str(&input.to_string());
            let command = input.get("command").and_then(Value::as_str).unwrap_or("");
            own.commands |= !home && name == "Bash" && !crate::shell::is_read_only(command);
        }
        own
    }

    /// Whether there is anything to look for on the disk.
    pub fn any(&self) -> bool {
        self.commands || self.said.contains('.')
    }

    pub fn made(&self, path: &Path) -> bool {
        self.commands || path.file_name().and_then(|n| n.to_str()).is_some_and(|name| self.said.contains(name))
    }
}

/// The check a fresh critic runs on a finished visual result.
pub(crate) struct VisualJob {
    pub request: String,
    pub files: Vec<PathBuf>,
    pub examples: Vec<PathBuf>,
}

impl VisualJob {
    pub fn new(request: &str, files: Vec<PathBuf>, examples: Vec<PathBuf>) -> VisualJob {
        VisualJob { request: request.to_string(), files, examples }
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
            , self.request.chars().take(4_000).collect::<String>(), files
        ) + &format!(
            "Real examples to hold it against (already found for this work; find one yourself too, in case these are the wrong ones):\n{}\nOpen the result the way the person will: for a page, start a local server if it needs one and use Browser to open and screenshot it; for an image, Read it; for a sound, play it; for a document, open it the way the person's program shows it; for another kind, use the program that shows or runs it. Open the real examples too. Look closely at the main thing first, then run or use it the way the person will. Put it beside the real thing at the same size, measure the differences with Compare, and report the differences that matter, biggest first, at most five. For each: what the real thing has, what this result has (with numbers where you can measure), and the change that closes it. If the whole approach cannot reach the result, say that first and name the right one. If you would not be able to tell the result from the real thing, or it fully does what was asked, reply exactly 'No difference that matters'. Do not change the result.\n",
            examples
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
        let got = deliverables(&[page.clone(), shot.clone(), model.clone(), clip.clone(), sound.clone(), code, dep, lib]);
        assert_eq!(got, [page, clip, model, shot, sound].into_iter().map(|p: PathBuf| p).collect::<Vec<_>>());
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
    fn the_critic_gets_the_request_the_result_and_real_examples_only() {
        let dir = tempfile::tempdir().unwrap();
        let job = VisualJob::new("Make a landing page styled after our product", vec![dir.path().join("index.html")], vec![dir.path().join("real.png")]);
        let call = job.call(dir.path());
        assert_eq!(call["subagent_type"], "critic");
        let prompt = call["prompt"].as_str().unwrap();
        assert!(prompt.contains("Make a landing page styled after our product"), "{prompt}");
        assert!(prompt.contains("- index.html"), "{prompt}");
        assert!(prompt.contains("real.png"), "{prompt}");
        assert!(prompt.contains("No difference that matters"), "{prompt}");
        assert!(!prompt.to_lowercase().contains("the maker says"), "no opinion from the maker: {prompt}");
    }
}
