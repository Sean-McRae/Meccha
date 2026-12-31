//! What a background command prints, for whoever looks at it: `watch` with a
//! `task_id`, `job`, and `get` `output` in docs/LIVE.md.

use super::{closed, emit, lock};
use crate::tools::BackgroundTask;
use serde_json::{json, Value};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// So much goes into one line; what is longer comes in several.
const PIECE: u64 = 256 * 1024;
const APART: Duration = Duration::from_millis(200);

/// The commands somebody looks at, each with the number of the look.
static WATCHED: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

/// A part of an output: from which byte to which, of how many.
#[derive(Debug, PartialEq)]
struct Part {
    text: String,
    from: u64,
    to: u64,
    size: u64,
}

impl Part {
    fn json(self) -> Value {
        json!({"text": self.text, "from": self.from, "to": self.to, "size": self.size})
    }
}

/// Where a line begins at or after the start of `bytes`; a character does
/// where no line ends in them.
fn line_start(bytes: &[u8]) -> usize {
    match bytes.iter().position(|byte| *byte == b'\n') {
        Some(at) if at + 1 < bytes.len() => at + 1,
        _ => bytes.iter().position(|byte| byte & 0xC0 != 0x80).unwrap_or(0),
    }
}

/// How much of `bytes` is whole lines; whole characters where it is none.
fn line_end(bytes: &[u8]) -> usize {
    match bytes.iter().rposition(|byte| *byte == b'\n') {
        Some(at) => at + 1,
        None => match std::str::from_utf8(bytes) {
            Err(err) if err.error_len().is_none() => err.valid_up_to(),
            _ => bytes.len(),
        },
    }
}

/// The part from `from` on, or without it the end of what stands before
/// `before`. `more`: the last line may still grow.
fn part(path: &Path, from: Option<u64>, before: Option<u64>, more: bool) -> std::io::Result<Part> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let end = before.unwrap_or(size).min(size);
    let start = from.unwrap_or_else(|| end.saturating_sub(PIECE)).min(end);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take((end - start).min(PIECE)).read_to_end(&mut bytes)?;
    let skip = if from.is_none() && start > 0 { line_start(&bytes) } else { 0 };
    let read = start + bytes.len() as u64;
    let take = if before.is_none() && (more || read < end) { line_end(&bytes[skip..]) } else { bytes.len() - skip };
    // A line that is not whole waits, unless it is longer than a part.
    let waits = more && !bytes[skip..].contains(&b'\n') && (bytes.len() as u64) < PIECE;
    let to = if waits { skip } else { skip + take };
    let text = crate::render::sanitize(&meccha_sys::term::decode(&bytes[skip..to]));
    Ok(Part { text, from: start + skip as u64, to: start + to as u64, size })
}

/// The part of the output that ends at `before`, at first its end.
pub(super) fn output(task: &BackgroundTask, before: Option<u64>) -> Result<Value, String> {
    part(&task.output_path, None, before, false).map(Part::json).map_err(|err| err.to_string())
}

/// Begin to tell what the command prints, from the end of what it has, or
/// end it.
pub(super) fn watch(task: BackgroundTask, on: bool) {
    static LOOKS: AtomicU64 = AtomicU64::new(1);
    let look = (task.id.clone(), LOOKS.fetch_add(1, Ordering::SeqCst));
    {
        let mut watched = lock(&WATCHED);
        watched.retain(|(id, _)| *id != task.id);
        if !on {
            return;
        }
        watched.push(look.clone());
    }
    std::thread::spawn(move || {
        let mut at = None;
        while !closed() && lock(&WATCHED).contains(&look) {
            // Asked before the reading: its last words are in the file then.
            let status = lock(&task.status).clone();
            let over = status != "running";
            let read = part(&task.output_path, at, None, !over);
            let (to, all) = read.as_ref().map_or((at.unwrap_or(0), true), |part| (part.to, part.to >= part.size));
            let grew = at.is_none_or(|at| at < to);
            if grew || (over && all) {
                let mut event = read.map_or_else(|_| json!({"text": "", "from": to, "to": to, "size": to}), Part::json);
                event["type"] = json!("job");
                event["task_id"] = json!(task.id);
                event["status"] = json!(status);
                emit(event);
            }
            at = Some(to);
            if over && all {
                return lock(&WATCHED).retain(|one| *one != look);
            }
            if !grew || all {
                std::thread::sleep(APART);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_is_read_in_whole_lines_from_its_end_and_as_it_grows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.log");
        std::fs::write(&path, "one\ntwo\nthr").unwrap();
        let read = part(&path, None, None, true).unwrap();
        assert_eq!((read.text.as_str(), read.from, read.to, read.size), ("one\ntwo\n", 0, 8, 11));
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        assert_eq!(part(&path, Some(8), None, true).unwrap().text, "three\n");
        // Its last line may have no end.
        std::fs::write(&path, "one\ntwo\nthr").unwrap();
        let read = part(&path, Some(8), None, false).unwrap();
        assert_eq!((read.text.as_str(), read.to), ("thr", 11));
    }

    #[test]
    fn what_stands_before_a_part_ends_where_that_begins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("job.log");
        let line = "a line of the output, and it has an ä\n";
        let all = line.repeat(20_000);
        std::fs::write(&path, &all).unwrap();
        let (mut parts, mut before) = (Vec::new(), None);
        loop {
            let read = part(&path, None, before, false).unwrap();
            before = Some(read.from);
            parts.insert(0, read.text);
            if read.from == 0 {
                break;
            }
        }
        assert!(parts.len() > 2 && parts.iter().all(|part| part.starts_with(line)), "{}", parts.len());
        assert_eq!(parts.concat(), all);
    }
}
