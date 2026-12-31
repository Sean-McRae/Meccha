//! Why something stood there, told when it is taken out.
//!
//! What looks odd or superfluous is often there on purpose: a rule nobody
//! would guess, a sentence somebody insisted on. The one who takes it out
//! does not know that he does not know, so he does not ask. Two places do
//! know: an earlier session, where the person asked for it, and the history
//! of the project, where a change says what it was for. So when a call takes
//! lines out of a file, both are looked through beside the work, and what
//! they say comes with the result. It is a fact, not advice: whether it still
//! holds is the agent's to judge, and the person's.
//!
//! Silent where nothing says why: when the lines came with the file itself,
//! or with a change that names no reason, or in this same session.

use crate::memory::history;
use crate::provider::{Block, Message};
use crate::sessions::SessionRecord;
use crate::tools::ToolContext;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the result waits for it; later it comes with the next one.
const WAIT: Duration = Duration::from_millis(250);
/// How long is looked, and how large a session may be to be looked through.
const LOOK: Duration = Duration::from_secs(4);
const LOG: u64 = 60 * 1024 * 1024;
/// Lines that are looked up of all a call takes out.
const LINES: usize = 12;

#[derive(Default)]
struct Inner {
    /// Found too late for the call it belongs to: for whom, and what.
    late: Vec<(String, String)>,
    told: HashSet<String>,
}

#[derive(Clone, Default)]
pub struct Reasons(Arc<Mutex<Inner>>);

impl Reasons {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// What a call takes out of a file.
pub struct TakenOut {
    file: PathBuf,
    lines: Vec<String>,
}

/// Words long enough to know something by, cut to their stem.
fn stems(text: &str) -> HashSet<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() > 3).map(|w| w.chars().take(6).collect()).collect()
}

/// The lines of `old` of which hardly anything is left in `new`.
fn gone(old: &str, new: &str) -> Vec<String> {
    let kept: HashSet<&str> = new.lines().map(str::trim).collect();
    let words = |text: &str| text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| w.chars().count() > 1).map(str::to_string).collect::<HashSet<String>>();
    let left = words(new);
    let mut out: Vec<String> = Vec::new();
    for line in old.lines().map(str::trim).filter(|l| !kept.contains(l)) {
        let own = words(line);
        // A bracket or a bare word is no thing of its own.
        if own.len() < 2 || line.chars().filter(|c| c.is_alphanumeric()).count() < 8 || own.iter().filter(|w| left.contains(*w)).count() * 2 >= own.len() {
            continue;
        }
        out.push(line.to_string());
    }
    // The longest say best what it was.
    out.sort_by_key(|l| std::cmp::Reverse(l.chars().count()));
    out.truncate(LINES);
    out
}

/// What the pieces a call writes leave out, as `(old, new)`.
fn pieces<'a>(name: &str, input: &'a Value) -> Vec<(&'a str, &'a str)> {
    let text = |v: &'a Value, key: &str| v[key].as_str().unwrap_or("");
    match name {
        "Edit" => vec![(text(input, "old_string"), text(input, "new_string"))],
        "MultiEdit" => input["edits"].as_array().into_iter().flatten().map(|e| (text(e, "old_string"), text(e, "new_string"))).collect(),
        "Write" => vec![("", text(input, "content"))],
        _ => Vec::new(),
    }
}

/// Seen before the call runs, for afterwards the file is another one.
pub fn before(ctx: &ToolContext, name: &str, input: &Value) -> Option<TakenOut> {
    let pieces = pieces(name, input);
    if pieces.is_empty() || crate::again::left_out("reason") {
        return None;
    }
    let file = crate::tools::resolve(ctx, input["file_path"].as_str()?);
    let lines: Vec<String> = if name == "Write" {
        let old = crate::code::regular(&file).ok().filter(|len| *len < 1024 * 1024).and_then(|_| std::fs::read_to_string(&file).ok())?;
        gone(&old, pieces[0].1)
    } else {
        // Moved to another place within the same call, it is not gone.
        let new = pieces.iter().map(|p| p.1).collect::<Vec<_>>().join("\n");
        pieces.iter().flat_map(|p| gone(p.0, &new)).take(LINES).collect()
    };
    (!lines.is_empty()).then_some(TakenOut { file, lines })
}

/// After the call went well: what is known by now.
pub async fn after(ctx: &ToolContext, taken: Option<TakenOut>) -> Option<String> {
    let reasons = ctx.state.reasons.clone();
    if let Some(taken) = taken {
        let (cwd, dir, session, store) = (ctx.cwd.clone(), ctx.session_dir.clone(), ctx.session_id.clone(), reasons.clone());
        let looking = tokio::task::spawn_blocking(move || {
            let until = Instant::now() + LOOK;
            let own = history::log_path(&dir);
            let logs: Vec<PathBuf> = history::project_logs(&dir, &session).into_iter().map(|l| l.path).filter(|p| *p != own && !p.starts_with(&dir)).collect();
            let said = asked_for(&logs, &taken, until).or_else(|| in_history(&cwd, &taken));
            if let Some((about, text)) = said {
                let mut inner = store.inner();
                if inner.told.insert(about) {
                    inner.late.push((session, text));
                }
            }
        });
        let _ = tokio::time::timeout(WAIT, looking).await;
    }
    let mut inner = reasons.inner();
    let at = inner.late.iter().position(|(session, _)| *session == ctx.session_id)?;
    Some(format!("\n{}", inner.late.remove(at).1))
}

fn clip(text: &str, most: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= most { text } else { format!("{}…", text.chars().take(most).collect::<String>().trim_end()) }
}

fn told(taken: &TakenOut, line: &str, why: &str) -> String {
    let file = taken.file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    format!("[Meccha: taken out of {file} was “{}”. {why} If that still holds and nobody asked for it to go, keep it in some form.]", clip(line, 120))
}

/// An earlier session in which the person asked for one of the lines: what
/// it is known by, and what is said of it.
fn asked_for(logs: &[PathBuf], taken: &TakenOut, until: Instant) -> Option<(String, String)> {
    // As it stands in a log.
    let written: Vec<(&String, String)> = taken.lines.iter().filter_map(|l| Some((l, serde_json::to_string(l).ok()?.trim_matches('"').to_string()))).collect();
    let name = taken.file.file_name()?.to_string_lossy().to_string();
    let mut made: Option<(String, String)> = None;
    for path in logs {
        if Instant::now() > until {
            break;
        }
        let Some(log) = crate::code::regular(path).ok().filter(|len| *len < LOG).and_then(|_| std::fs::read_to_string(path).ok()) else { continue };
        let found: Vec<&(&String, String)> = written.iter().filter(|(_, text)| log.contains(text.as_str())).collect();
        if found.is_empty() {
            continue;
        }
        let records: Vec<&str> = log.lines().collect();
        let message = |at: usize| match serde_json::from_str::<SessionRecord>(records[at]).ok()? {
            SessionRecord::Message { message, timestamp } => Some((message, timestamp)),
            _ => None,
        };
        for (at, record) in records.iter().enumerate().rev() {
            let here: Vec<&&(&String, String)> = found.iter().filter(|(_, text)| record.contains(text.as_str())).collect();
            if here.is_empty() || !record.contains("tool_use") {
                continue;
            }
            let Some((reply, _)) = message(at) else { continue };
            let Some((line, whole)) = here.iter().find_map(|(line, _)| Some((*line, puts_in(&reply, &name, line)?))) else { continue };
            let Some((words, day)) = (0..at).rev().filter(|i| records[*i].contains("\"user\"")).find_map(|i| message(i).and_then(|(m, ts)| Some((m.person_said()?, ts)))) else { continue };
            // Its words have to do with the line, else they are no reason.
            let shared = stems(line).intersection(&stems(&words)).count();
            if shared < if whole { 2 } else { 1 } {
                continue;
            }
            let day = day.get(..10).unwrap_or("").to_string();
            let said = (format!("said {line}"), told(taken, line, &format!("It came in on {day}, after the person had written: “{}”.", clip(&crate::memory::codes::for_another_chat(&words), 260))));
            if !whole {
                return Some(said);
            }
            made = Some(said);
        }
    }
    made
}

/// Whether a reply put this line into a file of that name, and whether it
/// wrote the whole file.
fn puts_in(reply: &Message, file: &str, line: &str) -> Option<bool> {
    let has = |text: &str| text.lines().any(|l| l.trim() == line);
    reply.content.iter().find_map(|block| {
        let Block::ToolUse { name, input, .. } = block else { return None };
        let path = input["file_path"].as_str()?;
        if path.rsplit(['/', '\\']).next() != Some(file) {
            return None;
        }
        pieces(name, input).iter().any(|(old, new)| has(new) && !has(old)).then_some(name == "Write")
    })
}

/// The change in the project's history that brought one of the lines, if it
/// says what it was for.
fn in_history(cwd: &Path, taken: &TakenOut) -> Option<(String, String)> {
    let dir = taken.file.parent().filter(|d| d.is_dir()).unwrap_or(cwd);
    let name = taken.file.file_name()?.to_string_lossy().to_string();
    let git = |args: &[&str]| crate::autonomy::git(dir, args);
    let blame = git(&["blame", "--line-porcelain", "HEAD", "--", &name])?;
    // The line as it stood, and the change it came with.
    let (mut all, mut now): (Vec<(String, &str)>, &str) = (Vec::new(), "");
    let mut head = true;
    for row in blame.lines() {
        if let Some(line) = row.strip_prefix('\t') {
            all.push((line.trim().to_string(), now));
            head = true;
        } else if std::mem::take(&mut head) {
            now = row.split(' ').next().unwrap_or("");
        }
    }
    let mut seen = HashSet::new();
    for line in &taken.lines {
        let Some(commit) = all.iter().find(|(l, _)| l == line).map(|(_, c)| *c) else { continue };
        // What most of the file came with is how it was made, and says
        // nothing of one line in it.
        if !seen.insert(commit) || all.iter().filter(|(_, c)| *c == commit).count() * 2 > all.len() {
            continue;
        }
        let Some(about) = git(&["show", "-s", "--format=%as%x00%s%x00%b", commit]) else { continue };
        let mut parts = about.splitn(3, '\0');
        let (day, subject, body) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let body: String = body.lines().filter(|l| !l.contains("-by:") && !l.trim().is_empty()).collect::<Vec<_>>().join(" ");
        // “Update index.html” names nothing.
        if subject.split_whitespace().count() < 4 && body.is_empty() || subject.starts_with("Merge ") {
            continue;
        }
        let words = if body.is_empty() { clip(subject, 200) } else { format!("{} {}", clip(subject, 160).trim_end_matches('.').to_string() + ".", clip(&body, 220)) };
        return Some((format!("change {commit}"), told(taken, line, &format!("It came with the change of {day} that says: “{words}” ({}).", &commit[..commit.len().min(8)]))));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{execute_tool, tests::test_context};
    use serde_json::json;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=A", "-c", "user.email=a@example.com"]).args(args).output().unwrap();
        assert!(ok.status.success(), "{args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    /// What comes with the result, also when it was found a little later.
    async fn heard(ctx: &ToolContext, name: &str, input: Value) -> String {
        execute_tool(ctx, "Read", &json!({"file_path": input["file_path"]})).await;
        let mut out = execute_tool(ctx, name, &input).await;
        assert!(!out.is_error, "{}", out.output);
        for _ in 0..40 {
            if out.output.contains("taken out of") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            out = execute_tool(ctx, "Glob", &json!({"pattern": "*.none"})).await;
        }
        out.output
    }

    #[test]
    fn a_line_is_gone_when_hardly_anything_of_it_is_left() {
        let old = "    if row.total < 0:\n        continue\n    lines.append(round(row.total, 2))\n}";
        assert_eq!(gone(old, "    lines.append(row.total)"), Vec::<String>::new(), "changed, not gone");
        assert_eq!(gone("Dogs must stay outside, says the landlord.\nDoors open at six.", "Doors open at six."), ["Dogs must stay outside, says the landlord."]);
        assert!(gone("a line that was moved further down", "first\n  a line that was moved further down").is_empty());
    }

    #[tokio::test]
    async fn what_a_change_was_for_comes_with_the_edit_that_takes_it_out() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        git(cwd, &["init", "-q"]);
        std::fs::write(cwd.join("pay.py"), "def pay(rows):\n    total = 0\n    for row in rows:\n        total += row.amount\n    return total\n").unwrap();
        git(cwd, &["add", "."]);
        git(cwd, &["commit", "-qm", "Add the program that sums up the payments"]);
        let guarded = "def pay(rows):\n    total = 0\n    for row in rows:\n        if row.currency_code in SKIPPED:\n            continue\n        total += row.amount\n    return total\n";
        std::fs::write(cwd.join("pay.py"), guarded).unwrap();
        git(cwd, &["commit", "-qam", "The bank sends test rows on Sundays; they must not be paid\n\nSigned-off-by: A <a@example.com>"]);
        let ctx = test_context(cwd);
        let said = heard(&ctx, "Edit", json!({"file_path": "pay.py", "old_string": "        if row.currency_code in SKIPPED:\n            continue\n", "new_string": ""})).await;
        assert!(said.contains("“if row.currency_code in SKIPPED:”") && said.contains("The bank sends test rows on Sundays; they must not be paid”"), "{said}");
        assert!(!said.contains("Signed-off"), "{said}");
        // Said once; and what came with the file itself has no reason of its own.
        std::fs::write(cwd.join("pay.py"), guarded).unwrap();
        for (old, new) in [("        if row.currency_code in SKIPPED:\n", ""), ("        total += row.amount\n", "")] {
            execute_tool(&ctx, "Read", &json!({"file_path": "pay.py"})).await;
            let out = execute_tool(&ctx, "Edit", &json!({"file_path": "pay.py", "old_string": old, "new_string": new})).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            let next = execute_tool(&ctx, "Glob", &json!({"pattern": "*.none"})).await;
            assert!(!format!("{}{}", out.output, next.output).contains("taken out of"), "{}{}", out.output, next.output);
        }
    }

    #[tokio::test]
    async fn what_the_person_asked_for_in_an_earlier_session_comes_too() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        let mut ctx = test_context(cwd);
        let logs = cwd.join(".meccha-test/projects/p");
        ctx.session_dir = logs.join("now.files");
        std::fs::create_dir_all(&ctx.session_dir).unwrap();
        let line = "Dogs have to stay outside, also small ones.";
        let record = |message: Value| json!({"type": "message", "message": message, "timestamp": "2026-12-03T10:00:00Z"}).to_string();
        let earlier = [
            record(json!({"role": "user", "content": [{"type": "text", "text": "our landlord insists that no dogs come in, put that on the flyer"}]})),
            record(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Edit", "input": {"file_path": "/old/place/flyer.md", "old_string": "Doors open at six.", "new_string": format!("Doors open at six.\n{line}")}}]})),
            record(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "Updated", "is_error": false}]})),
        ];
        std::fs::write(logs.join("earlier.jsonl"), earlier.join("\n") + "\n").unwrap();
        std::fs::write(cwd.join("flyer.md"), format!("# Summer party\n\nDoors open at six.\n{line}\nCake at eight.\n")).unwrap();
        // The whole file written anew, without it.
        let said = heard(&ctx, "Write", json!({"file_path": "flyer.md", "content": "# Summer party\n\nDoors open at six. Cake at eight.\n"})).await;
        assert!(said.contains("on 2026-12-03, after the person had written: “our landlord insists that no dogs come in"), "{said}");
        // Of another line nobody ever said anything.
        let out = heard_nothing(&ctx, json!({"file_path": "flyer.md", "content": "# Summer party\n"})).await;
        assert!(!out.contains("taken out of"), "{out}");
    }

    async fn heard_nothing(ctx: &ToolContext, input: Value) -> String {
        let first = execute_tool(ctx, "Write", &input).await.output;
        tokio::time::sleep(Duration::from_millis(600)).await;
        first + &execute_tool(ctx, "Glob", &json!({"pattern": "*.none"})).await.output
    }
}
