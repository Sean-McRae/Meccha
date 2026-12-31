//! Compare: exact facts about a file, and the exact differences between
//! two (the work is in `crates/compare`).
//!
//! Looking gives a model an impression; this gives it a measurement it can
//! work towards until nothing differs, whatever the work is.

use super::{ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Compare",
        "Measures instead of guessing. With reference alone: exactly what is in it (a picture at its true size, every color, every pixel as text; a sound's levels by time and pitch; text, data, a folder). With result too: exactly how it differs from the reference (3D files too), biggest difference first, with the fix, until it says Identical. Pictures also come back side by side. For an original of a kind, give several real examples as reference (paths, or a folder of them): alone they are measured for what the real ones share (also the parts their makers use again); with your result it says where yours falls outside them, with the fix. Save anything you can to a file to compare it: a screenshot, a program's output, a recording.",
        json!({
            "type": "object",
            "properties": {
                "reference": {"type": ["string", "array"], "items": {"type": "string"}, "description": "The real thing: a file or folder, or a list of several real examples."},
                "result": {"type": "string", "description": "Your version of it."},
                "blind": {"type": "boolean", "description": "For a judge: the result among the real examples in one row, in random order and unlabelled. Say which is the odd one out and why, before anything else."},
                "region": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 2, "maxItems": 4, "description": "One part, exactly: [x, y, width, height] at true size, or [first line, last line] of text."}
            },
            "required": ["reference"]
        }),
    )
}

/// The files a call reads: each is checked as a Read of it.
pub fn reads(input: &Value) -> Vec<String> {
    let mut all = references(input);
    all.extend(input["result"].as_str().filter(|p| !p.trim().is_empty()).map(str::to_string));
    all
}

fn references(input: &Value) -> Vec<String> {
    paths_in(&input["reference"])
}

/// One path or a list of them, also when a model sends the list as text.
pub(crate) fn paths_in(value: &Value) -> Vec<String> {
    let one = |v: &Value| v.as_str().filter(|p| !p.trim().is_empty()).map(str::to_string);
    match value {
        Value::Array(many) => many.iter().filter_map(one).collect(),
        // Some models send the list as text.
        Value::String(s) if s.trim_start().starts_with('[') => match serde_json::from_str::<Vec<String>>(s) {
            Ok(many) => many.into_iter().filter(|p| !p.trim().is_empty()).collect(),
            Err(_) => vec![s.clone()],
        },
        other => one(other).into_iter().collect(),
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let paths: Vec<PathBuf> = reads(input).iter().map(|p| resolve_user_path(p, &ctx.cwd)).collect();
        let examples: Vec<PathBuf> = paths[..references(input).len()].to_vec();
        let Some(reference) = examples.first().cloned() else {
            return ToolOutcome::err("reference is missing: the path of the real thing to measure.");
        };
        for path in &paths {
            match std::fs::metadata(path) {
                Err(e) => return ToolOutcome::err(format!("Cannot open {}: {e}.", path.display())),
                Ok(m) if !m.is_file() && !m.is_dir() => return ToolOutcome::err(format!("{} is not a regular file or folder.", path.display())),
                Ok(_) => {}
            }
            if super::fs_tools::blocked_secret_file(path) {
                crate::security::secrets::register_env_file(path);
            }
        }
        let result = paths.get(examples.len()).cloned();
        if let (1, Some(result)) = (examples.len(), result.as_ref().filter(|r| super::solid::reads(r) && super::solid::reads(&reference))) {
            return super::solid::compare(ctx, &reference, result).await;
        }
        let together = examples.len();
        let region = input.get("region").and_then(Value::as_array).map(|r| {
            let n = |i: usize| r.get(i).and_then(Value::as_u64).unwrap_or(0).min(u32::MAX as u64) as u32;
            [n(0), n(1), n(2), n(3)]
        });
        let options = meccha_compare::Options { region };
        let (from, to) = (reference.clone(), result.clone());
        // Several examples, or a folder of them for one file.
        let set = result.as_ref().is_some_and(|r| examples.len() > 1 || (reference.is_dir() && r.is_file()));
        let many = result.is_none() && examples.len() > 1;
        let blind = result.is_some() && input["blind"].as_bool() == Some(true);
        let done = tokio::task::spawn_blocking(move || match &to {
            Some(to) if blind => {
                let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_nanos() as u64).unwrap_or(1);
                meccha_compare::blind_row(&examples, to, seed).map(|(report, _)| report)
            }
            Some(to) if set => meccha_compare::compare_with_examples(&examples, to),
            Some(to) => meccha_compare::compare(&from, to, &options),
            None if many => meccha_compare::measure_examples(&examples),
            None => meccha_compare::measure(&from, &options),
        })
        .await;
        let report = match done {
            Ok(Ok(report)) => report,
            Ok(Err(e)) => return ToolOutcome::err(e),
            Err(e) => return ToolOutcome::err(format!("The comparison failed: {e}")),
        };
        let mut read = ctx.state.read_files.lock().unwrap();
        read.extend(paths.iter().filter(|p| p.is_file()).cloned());
        drop(read);
        let about = |p: &Path| super::fs_tools::rel_display(&ctx.cwd, p);
        if let Some(result) = result.as_deref().filter(|_| report.same) {
            ctx.state.memory.note_outcome(&format!("Compare {} with {}", about(result), about(&reference)), true, "");
        }
        if let Some(result) = result.as_deref().filter(|_| set && !blind) {
            ctx.state.memory.note_outcome(&format!("Compare {} with real examples", about(result)), report.fits, "");
        }
        let mut held = ctx.state.held.lock().unwrap();
        // Several measured together are what the agent takes for the real ones.
        let real: Vec<PathBuf> = paths.iter().take(together).filter(|p| p.is_file()).cloned().collect();
        if held.is_none() && real.len() > 1 && !blind {
            *held = Some(crate::judge::Held::new("the ones you measured", real));
        }
        if let (Some(held), Some(result)) = (held.as_mut(), result.as_deref().filter(|_| set)) {
            held.note(result);
        }
        drop(held);
        let mut text = report.text;
        let image = report.picture.and_then(|png| {
            // A PNG's size is at a fixed place in its header.
            let side = |at: usize| Some(u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?));
            let (width, height) = (side(16)?, side(20)?);
            text.push_str(if blind {
                "\nDecide first: which one does not belong, how sure are you, and what gives it away, biggest first. Compare without blind then shows it at the right end."
            } else if many {
                "\nAttached: the real examples in one row, at one scale."
            } else if set { "\nAttached: up to five of the real examples, then yours at the right end, at one scale." } else if result.is_some() { "\nAttached, left to right: the reference, the result, and in red where they differ." } else { "\nAttached: the picture enlarged, nothing blurred." });
            Some(super::picture::block(&png, "image/png", if blind { "the row".to_string() } else { about(result.as_deref().unwrap_or(&reference)) }, width, height))
        });
        ToolOutcome { output: text, is_error: false, image }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::Decision;

    fn ctx(dir: &std::path::Path) -> ToolContext {
        crate::tools::tests::test_context(dir)
    }

    #[tokio::test]
    async fn measures_compares_and_notes_only_a_perfect_match() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "one\n2\n").unwrap();
        let run = |input: Value| {
            let ctx = &ctx;
            async move { crate::tools::execute_tool(ctx, "Compare", &input).await }
        };
        assert!(run(json!({"reference": "a.txt"})).await.output.contains("Text: 2 lines"));
        let off = run(json!({"reference": "a.txt", "result": "b.txt"})).await;
        assert!(!off.is_error && off.output.contains("reference: two") && off.output.contains("result: 2"), "{}", off.output);
        assert!(ctx.state.memory.take_outcomes().is_empty());
        std::fs::write(dir.path().join("b.txt"), "one\ntwo\n").unwrap();
        assert!(run(json!({"reference": "a.txt", "result": "b.txt"})).await.output.contains("Identical"));
        assert_eq!(ctx.state.memory.take_outcomes().len(), 1);
        // Several real examples: an original belongs with them or is told why not.
        for i in 0..4 {
            std::fs::write(dir.path().join(format!("e{i}.txt")), format!("We fixed {i} things today. They all work now.\n").repeat(5)).unwrap();
        }
        std::fs::write(dir.path().join("mine.txt"), "We added 7 things today. They all pass now.\n".repeat(5)).unwrap();
        let set = run(json!({"reference": ["e0.txt", "e1.txt", "e2.txt", "e3.txt"], "result": "mine.txt"})).await;
        assert!(set.output.contains("against 4 real examples") && set.output.contains("Nothing measured sets it apart"), "{}", set.output);
        assert_eq!(ctx.state.memory.take_outcomes().get("Compare mine.txt with real examples").map(|o| o.0), Some(true));
        assert!(run(json!({"reference": ["e0.txt", "e1.txt", "e2.txt"]})).await.output.contains("What 3 real examples share"));
        assert!(run(json!({"reference": "gone.txt"})).await.is_error);
        assert!(run(json!({"reference": ""})).await.is_error);
    }

    #[test]
    fn both_files_are_held_to_the_rules_for_reading_them() {
        let dir = tempfile::tempdir().unwrap();
        let engine = |deny: &str| {
            let rules = crate::context::PermissionsSettings { deny: vec![deny.to_string()], ..Default::default() };
            crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::Default, false, &rules, &[], &[])
        };
        let hidden = json!({"reference": ["a.txt", "secret/b.txt"], "result": "c.txt"});
        assert!(matches!(engine("Read(secret/**)").check("Compare", &hidden), Decision::Deny(_)));
        let call = json!({"reference": "a.txt", "result": "secret/b.txt"});
        assert!(matches!(engine("Read(secret/**)").check("Compare", &call), Decision::Deny(_)));
        assert!(matches!(engine("Read(other/**)").check("Compare", &call), Decision::Allow));
    }
}
