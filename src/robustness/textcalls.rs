//! Tool calls written as text: adversarial, sloppy and enormous model
//! output never panics, never hangs, never invents a call, and the stream
//! filter never shows markup or loses text however the reply is split.

use super::Rng;
use crate::provider::ToolDef;
use crate::textcalls::{extract, StreamFilter};
use serde_json::json;
use std::time::{Duration, Instant};

fn tools() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            "Bash",
            "",
            json!({"type": "object", "properties": {"command": {"type": "string"}, "timeout": {"type": "integer"}}}),
        ),
        ToolDef::new(
            "Edit",
            "",
            json!({"type": "object", "properties": {"file_path": {"type": "string"}, "old_string": {"type": "string"}, "new_string": {"type": "string"}, "replace_all": {"type": "boolean"}}}),
        ),
    ]
}

/// Fragments models actually emit, plus noise.
const PIECES: &[&str] = &[
    "<tool_call>", "</tool_call>", "<function=Bash>", "<function=Edit>", "</function>", "<parameter=command>",
    "<parameter=file_path>", "</parameter>", "<invoke name=\"Bash\">", "</invoke>", "<parameter name=\"command\">",
    "[TOOL_CALLS]", "<|python_tag|>", "<｜tool▁call▁begin｜>", "<｜tool▁sep｜>", "functions.Bash:", "{", "}", "[", "]",
    "\"name\": \"Bash\"", "\"arguments\": ", "{\"command\": \"ls\"}", "\"", ":", ",", "\n", "\r\n", " ", "ls -la",
    "é", "🦀", "｜", "▁", "<", ">", "</", "=", "'", "\\", "```json\n", "```", "<Bash>", "</Bash>", "<command>",
    "</command>", "true", "5000", "<tool_use>", "a < b", "x > y", "\u{0}", "\u{feff}", "<|tool_call|>",
];

fn random_text(rng: &mut Rng, max_pieces: usize) -> String {
    (0..rng.below(max_pieces) + 1).map(|_| *rng.pick(PIECES)).collect()
}

#[test]
fn random_markup_never_panics_and_only_calls_tools_that_exist() {
    let tools = tools();
    let mut rng = Rng::new(1);
    for _ in 0..20_000 {
        let text = random_text(&mut rng, 40);
        if let Some((prose, calls)) = extract(&text, &tools) {
            assert!(!calls.is_empty());
            assert!(calls.iter().all(|c| c.name == "Bash" || c.name == "Edit"), "{text:?}: {calls:?}");
            assert!(calls.iter().all(|c| c.input.is_object()), "{text:?}: {calls:?}");
            assert!(text.starts_with(prose.as_str()) || prose.is_empty(), "prose is a prefix of the reply: {text:?} / {prose:?}");
        }
    }
}

#[test]
fn the_stream_filter_loses_nothing_and_shows_no_markup_however_the_reply_is_split() {
    let mut rng = Rng::new(2);
    for _ in 0..5_000 {
        let text = random_text(&mut rng, 30);
        // Random splits at character boundaries, empty deltas included.
        let chars: Vec<char> = text.chars().collect();
        let mut f = StreamFilter::default();
        let mut shown = String::new();
        let mut at = 0;
        while at < chars.len() {
            if rng.chance(10) {
                shown.push_str(&f.push(""));
            }
            let len = (rng.below(5) + 1).min(chars.len() - at);
            let delta: String = chars[at..at + len].iter().collect();
            shown.push_str(&f.push(&delta));
            at += len;
        }
        let held = f.finish();
        assert_eq!(format!("{shown}{held}"), text, "nothing lost or duplicated");
        // Whatever the split, markup stays off the screen.
        if let Some(start) = text.find("<tool_call>") {
            assert!(shown.len() <= start, "markup shown: {text:?} → {shown:?}");
        }
    }
}

#[test]
fn enormous_and_adversarial_replies_are_parsed_in_linear_time() {
    let tools = tools();
    let n = 200_000;
    let cases: Vec<(&str, String)> = vec![
        ("lt-flood", format!("<tool_call>{}", "<".repeat(n))),
        ("unclosed-tags", format!("<tool_call>{}", "<a".repeat(n / 2))),
        ("bracket-flood", format!("[TOOL_CALLS]{}", "[".repeat(n))),
        ("brace-flood", format!("<tool_call>{}", "{".repeat(n))),
        ("quote-flood", format!("<tool_call>{{\"name\": \"Bash\", \"arguments\": {{\"command\": \"{}", "\\\"".repeat(n / 2))),
        ("many-params", format!("<function=Bash>{}", "<parameter=command>ls</parameter>".repeat(n / 30))),
        ("many-calls", "<function=Bash><parameter=command>ls</parameter></function>".repeat(n / 60)),
        ("names-then-braces", format!("<tool_call>{}", "Bash{".repeat(n / 5))),
        ("deep-json", format!("<tool_call>{}", "[{\"a\":".repeat(n / 6))),
        ("no-marker-json", format!("{{\"name\": \"Bash\", \"arguments\": {{\"command\": \"{}\"}}}}", "x".repeat(n))),
    ];
    for (name, text) in cases {
        let started = Instant::now();
        let _ = extract(&text, &tools);
        let mut f = StreamFilter::default();
        for chunk in text.as_bytes().chunks(97) {
            // Deltas arrive at character boundaries; these texts are ASCII
            // apart from none.
            let _ = f.push(std::str::from_utf8(chunk).unwrap());
        }
        let _ = f.finish();
        assert!(started.elapsed() < Duration::from_secs(5), "{name}: {:?}", started.elapsed());
    }
}

#[test]
fn sloppy_calls_from_real_models_still_run() {
    let tools = tools();
    let cases = [
        // Unclosed everything (reply cut off), CRLF line endings.
        ("<tool_call>\r\n<function=Bash>\r\n<parameter=command>\r\nls -la\r\n", json!({"command": "ls -la"})),
        // Uppercase tags and attribute quotes of both kinds.
        ("<INVOKE NAME='Bash'><PARAMETER NAME=\"command\">pwd</PARAMETER></INVOKE>", json!({"command": "pwd"})),
        // Trailing prose after the call.
        ("<tool_call>{\"name\": \"Bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>\nDone!", json!({"command": "ls"})),
        // Arguments double-encoded as a string.
        ("[TOOL_CALLS][{\"name\": \"bash\", \"arguments\": \"{\\\"command\\\": \\\"ls\\\"}\"}]", json!({"command": "ls"})),
    ];
    for (text, input) in cases {
        let (_, calls) = extract(text, &tools).unwrap_or_else(|| panic!("no call in {text:?}"));
        assert_eq!(calls.len(), 1, "{text:?}: {calls:?}");
        assert_eq!(calls[0].name, "Bash");
        assert_eq!(calls[0].input, input, "{text:?}");
    }
}
