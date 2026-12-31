//! A command of the person's own (`!`). Its output comes through pipes, and
//! its keyboard is a terminal, so it asks what it would ask in one; what it
//! asks is put to the person as an `ask` of the kind `input`.

use super::prompter::{type_in, Typed};
use crate::tools::terminal::{clean_log, encode_key, hidden, keep_secret};
use crate::tools::ToolContext;
use meccha_sys::keyboard::{self, Echo, Look};
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;
use tokio::time::Instant;

pub(crate) struct Ran {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
}

/// After this long without output is looked whether it asks; then less and
/// less often, as a command that works in silence is the usual one.
const QUIET: Duration = Duration::from_millis(250);
const SELDOM: Duration = Duration::from_secs(2);
/// While it prints, its last lines are told at most this often.
const APART: Duration = Duration::from_millis(200);
const LINES: usize = 5;
/// The end of its output, shown beside a question.
const SHOWN: usize = 4_000;

/// One of its two streams.
#[derive(Default)]
struct Stream {
    bytes: Vec<u8>,
    /// How long it was when something was last typed.
    before: usize,
    open: bool,
}

impl Stream {
    /// The line it stopped in since something was last typed.
    fn row(&self) -> String {
        let new = &self.bytes[self.before..];
        let from = new.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let from = from.max(new.len().saturating_sub(SHOWN));
        clean_log(&meccha_sys::term::decode(&new[from..])).trim().to_string()
    }
}

/// It waits for an answer: a line that ends as a question does, or that says
/// what to press.
fn is_question(row: &str) -> bool {
    let words = row.to_lowercase();
    // `(yes/no)` and `[main]`, not the end of a progress bar.
    let choice = |from: char, to: char| row.ends_with(to) && row.rfind(from).is_some_and(|at| row[at..].chars().any(char::is_alphanumeric));
    row.ends_with([':', '?', '>', '$', '›', '❯', '：', '？']) || choice('(', ')') || choice('[', ']') || ["press ", "enter ", "type "].iter().any(|word| words.contains(word))
}

/// What it asks, when it does. `looked`: the terminal when something was last
/// typed there.
fn asked(look: &Look, looked: Option<u64>, out: &Stream, err: &Stream) -> Option<String> {
    // What it writes to the terminal itself is for the person alone.
    let row = clean_log(&look.row).trim().to_string();
    if !row.is_empty() && looked != Some(look.at) {
        return Some(row);
    }
    let rows = [err.row(), out.row()];
    if look.echo == Echo::Off && (looked.is_none() || rows.iter().any(|row| !row.is_empty())) {
        return Some(rows.into_iter().find(|row| !row.is_empty()).unwrap_or_default());
    }
    rows.into_iter().find(|row| is_question(row))
}

/// The last lines of what came, one that is being written included.
fn tail(stream: &Stream, secrets: &[String]) -> Vec<String> {
    let from = stream.bytes.len().saturating_sub(SHOWN);
    let text = masked(clean_log(&meccha_sys::term::decode(&stream.bytes[from..])), secrets);
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect();
    lines[lines.len().saturating_sub(LINES)..].iter().map(|line| line.to_string()).collect()
}

/// The end of both streams.
fn shown(out: &Stream, err: &Stream) -> String {
    let end = |stream: &Stream| {
        let from = stream.bytes.len().saturating_sub(SHOWN);
        clean_log(&meccha_sys::term::decode(&stream.bytes[from..])).trim().to_string()
    };
    [end(out), end(err)].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}

/// What was typed unseen is shown nowhere.
fn masked(text: String, secrets: &[String]) -> String {
    secrets.iter().fold(text, |text, secret| text.replace(secret.as_str(), "••••"))
}

/// What came of a question: whether they stopped the command, and the secret
/// that was typed.
struct Answered {
    stopped: bool,
    secret: Option<String>,
}

/// Put `prompt` to the person and type what they answer.
async fn ask(ctx: ToolContext, keys: Arc<keyboard::Keyboard>, prompt: String, screen: String, echo: Echo) -> io::Result<Answered> {
    let stopped = Ok(Answered { stopped: true, secret: None });
    let secret = hidden(echo, &prompt);
    let (typed, kept) = match type_in(&ctx, "Your command", &prompt, &screen, secret).await {
        Typed::Stopped | Typed::Closed => return stopped,
        Typed::Keys(named) if named.iter().any(|key| key == "ctrl+c") => return stopped,
        Typed::Keys(named) => (named.iter().filter_map(|key| encode_key(key, false)).flatten().map(char::from).collect::<String>(), None),
        Typed::Text(text) => {
            let text = text.trim_end_matches(['\r', '\n']).to_string();
            let kept = (secret && keep_secret(&text, echo, &prompt)).then(|| text.clone());
            (format!("{}\r", text.replace("\r\n", "\r").replace('\n', "\r")), kept)
        }
    };
    tokio::task::spawn_blocking(move || keys.press(&typed)).await??;
    Ok(Answered { stopped: false, secret: kept })
}

/// Run `command` as they typed it. `None`: they stopped it at a question.
pub(crate) async fn run(ctx: &ToolContext, command: &str) -> io::Result<Option<Ran>> {
    let (mut child, keys) = keyboard::spawn(&meccha_sys::shell::run(command), |process| {
        process.current_dir(&ctx.cwd).env("MECCHA", "1").env("MECCHA_SESSION_ID", &ctx.session_id).kill_on_drop(true);
    })?;
    // What it started stops with it, now or when Meccha ends.
    let mut group = crate::tools::shell::GroupGuard::new(child.id());
    let keys = Arc::new(keys);
    let (Some(mut from_out), Some(mut from_err)) = (child.stdout.take(), child.stderr.take()) else { return Err(io::Error::other("it has no output")) };
    let (mut out, mut err) = (Stream { open: true, ..Default::default() }, Stream { open: true, ..Default::default() });
    let mut status = None;
    let mut secrets: Vec<String> = Vec::new();
    // The terminal when something was last typed, and when it last asked.
    let (mut looked, mut at_ask) = (None, 0);
    let mut open: Option<Pin<Box<dyn Future<Output = io::Result<Answered>> + Send>>> = None;
    let (mut pause, mut next) = (QUIET, Instant::now() + QUIET);
    // What is still to be told, from which stream, and when.
    let (mut told, mut tell): (Instant, Option<(bool, Instant)>) = (Instant::now(), None);
    while status.is_none() || out.open || err.open {
        for stream in [&mut out, &mut err] {
            stream.bytes.reserve(16 << 10);
        }
        if let Some((from_err, _)) = tell.take_if(|(_, at)| *at <= Instant::now()) {
            super::command_prints(&tail(if from_err { &err } else { &out }, &secrets));
            told = Instant::now();
        }
        let due = tell.map(|(_, at)| at);
        let news = tokio::select! {
            biased;
            // First, so that no answer is lost to output that comes with it.
            answered = async { match open.as_mut() { Some(open) => open.await, None => std::future::pending().await } }, if open.is_some() => {
                open = None;
                let answered = answered?;
                if answered.stopped {
                    return Ok(None);
                }
                secrets.extend(answered.secret);
                looked = Some(at_ask);
                (out.before, err.before) = (out.bytes.len(), err.bytes.len());
                true
            }
            got = from_out.read_buf(&mut out.bytes), if out.open => {
                out.open = got? > 0;
                tell = out.open.then(|| (false, due.unwrap_or(told + APART))).or(tell);
                true
            }
            got = from_err.read_buf(&mut err.bytes), if err.open => {
                err.open = got? > 0;
                tell = err.open.then(|| (true, due.unwrap_or(told + APART))).or(tell);
                true
            }
            ended = child.wait(), if status.is_none() => { status = Some(ended?); true }
            _ = tokio::time::sleep_until(due.unwrap_or(next)), if due.is_some() => continue,
            _ = tokio::time::sleep_until(next), if open.is_none() && status.is_none() => false,
        };
        if news {
            // It goes on by itself, so what it asked is no longer asked.
            open = None;
            (pause, next) = (QUIET, Instant::now() + QUIET);
            continue;
        }
        let at = keys.clone();
        let look = tokio::task::spawn_blocking(move || at.look()).await?;
        match asked(&look, looked, &out, &err) {
            Some(prompt) => {
                at_ask = look.at;
                let prompt = if prompt.is_empty() { command.to_string() } else { masked(prompt, &secrets) };
                let screen = masked(shown(&out, &err), &secrets);
                open = Some(Box::pin(ask(ctx.clone(), keys.clone(), prompt, screen, look.echo)));
            }
            None => {
                pause = (pause * 2).min(SELDOM);
                next = Instant::now() + pause;
            }
        }
    }
    group.finished = true;
    let text = |stream: Stream| masked(meccha_sys::term::decode(&stream.bytes), &secrets);
    Ok(Some(Ran { stdout: text(out), stderr: text(err), code: status.and_then(|status| status.code()) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(text: &str, before: usize) -> Stream {
        Stream { bytes: text.as_bytes().to_vec(), before, open: true }
    }

    #[test]
    fn a_question_is_told_from_a_command_at_work() {
        let look = |echo, row: &str, at| Look { echo, row: row.into(), at };
        let none = || stream("", 0);
        let quiet = look(Echo::On, "", 0);
        assert_eq!(asked(&quiet, None, &stream("Setup\nName: ", 0), &none()).as_deref(), Some("Name:"));
        assert_eq!(asked(&quiet, None, &none(), &stream("Go on? [y/N] ", 0)).as_deref(), Some("Go on? [y/N]"));
        assert_eq!(asked(&quiet, None, &stream("Press any key to continue . . . ", 0), &none()).as_deref(), Some("Press any key to continue . . ."));
        for at_work in ["", "Compiling meccha ...", "[=====     ]", "Next:\n", "\x1b[2KDone:\r 46%"] {
            assert_eq!(asked(&quiet, None, &stream(at_work, 0), &none()), None, "{at_work:?}");
        }
        // Answered is answered, until it writes something new.
        assert_eq!(asked(&quiet, Some(0), &stream("Name: ", 6), &none()), None);
        assert_eq!(asked(&quiet, Some(0), &stream("Name: Age: ", 6), &none()).as_deref(), Some("Age:"));
        // At the terminal itself, and where nothing is shown.
        let sudo = look(Echo::Off, "[sudo] password for sean: ", 26);
        assert_eq!(asked(&sudo, None, &none(), &none()).as_deref(), Some("[sudo] password for sean:"));
        assert_eq!(asked(&sudo, Some(26), &none(), &none()), None, "it checks what was typed");
        assert_eq!(asked(&look(Echo::Off, "", 0), None, &none(), &none()).as_deref(), Some(""));
    }
}
