//! What Windows plays, heard from inside WSL: a Meccha for Windows does the
//! listening there and sends it through a pipe. Asked on one line of JSON,
//! it answers on one line; for sound there follow packets: the number of
//! samples (four bytes, little-endian), whether the program has its sound
//! open (one byte: 0 no, 1 yes, 2 not known), then the samples with 16 bits.

use crate::{Played, Result, Running, Target};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// What starts a Meccha as the helper.
pub const FLAG: &str = "--ears-helper";
const START: Duration = Duration::from_secs(20);
const MOMENT: Duration = Duration::from_millis(50);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Ask {
    Hear(Target),
    Running,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Ok,
    Running(Vec<Running>),
    Error(String),
}

fn say(to: &mut impl Write, answer: &Answer) -> bool {
    serde_json::to_string(answer).is_ok_and(|line| writeln!(to, "{line}").and_then(|()| to.flush()).is_ok())
}

/// Be the helper: answer one question, and end when nobody listens any more.
pub fn serve(from: impl BufRead + Send + 'static, mut to: impl Write) {
    let mut lines = from.lines();
    let ask = lines.next().and_then(|l| l.ok()).and_then(|l| serde_json::from_str::<Ask>(l.trim_start_matches('\u{feff}')).ok());
    match ask {
        None => {
            say(&mut to, &Answer::Error("the question was not understood".into()));
        }
        Some(Ask::Running) => {
            say(&mut to, &crate::running_here().map_or_else(Answer::Error, Answer::Running));
        }
        Some(Ask::Hear(target)) => match crate::here(&target) {
            Err(e) => {
                say(&mut to, &Answer::Error(e));
            }
            Ok(source) => {
                if say(&mut to, &Answer::Ok) {
                    // The asking side closes its end when it has heard enough.
                    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let seen = over.clone();
                    std::thread::spawn(move || {
                        while matches!(lines.next(), Some(Ok(_))) {}
                        seen.store(true, std::sync::atomic::Ordering::Relaxed);
                    });
                    send(source, to, &over);
                }
            }
        },
    }
}

fn send(mut source: Box<dyn Played>, mut to: impl Write, over: &std::sync::atomic::AtomicBool) {
    while !over.load(std::sync::atomic::Ordering::Relaxed) {
        let Ok(sound) = source.read() else { return };
        let mut packet = (sound.len() as u32).to_le_bytes().to_vec();
        packet.push(source.open().map_or(2, u8::from));
        packet.extend(sound.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()));
        if to.write_all(&packet).and_then(|()| to.flush()).is_err() {
            return;
        }
    }
}

/// `meccha --ears-helper`.
pub fn helper() -> ! {
    serve(BufReader::new(std::io::stdin()), std::io::stdout());
    std::process::exit(0)
}

fn helper_command() -> Result<Command> {
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("meccha.exe")).find(|p| p.is_file());
    let exe = std::env::var_os("MECCHA_WINDOWS_EXE").map(std::path::PathBuf::from).or_else(on_path);
    let exe = exe.ok_or("Meccha runs inside WSL here, and what Windows plays can only be heard by a Meccha for Windows. The person installs it there once; then this works from WSL too")?;
    let mut command = Command::new(exe);
    command.arg(FLAG);
    Ok(command)
}

/// Asks, and gives the answer with the two ends that stay open.
fn ask(mut command: Command, ask: &Ask) -> Result<(Answer, Child, ChildStdin, Box<dyn Read + Send>)> {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("Meccha for Windows did not start: {e}"))?;
    let (Some(mut to), Some(out)) = (child.stdin.take(), child.stdout.take()) else { return Err("Meccha for Windows has no pipes".into()) };
    let line = serde_json::to_string(ask).map_err(|e| e.to_string())?;
    let _ = writeln!(to, "{line}").and_then(|()| to.flush());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut out = BufReader::new(out);
        let mut line = String::new();
        let read = out.read_line(&mut line);
        let _ = tx.send((read.is_ok().then_some(line), out));
    });
    let answer = rx.recv_timeout(START).ok().and_then(|(line, out)| Some((serde_json::from_str::<Answer>(&line?).ok()?, out)));
    let Some((answer, out)) = answer else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("The Meccha for Windows that is installed cannot listen for this one yet: it is older, or did not start. Update it there (meccha update)".into());
    };
    Ok((answer, child, to, Box::new(out)))
}

pub fn running() -> Result<Vec<Running>> {
    let (answer, mut child, to, _) = ask(helper_command()?, &Ask::Running)?;
    drop(to);
    let _ = child.wait();
    match answer {
        Answer::Running(all) => Ok(all),
        Answer::Error(e) => Err(e),
        Answer::Ok => Err("Meccha for Windows answered something else".into()),
    }
}

pub struct Remote {
    child: Child,
    /// Closing it is how the helper learns that it is over.
    to: Option<ChildStdin>,
    from: Receiver<(Option<bool>, Vec<f32>)>,
    open: Option<bool>,
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.to = None;
        for _ in 0..40 {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Remote {
    pub fn open(target: &Target) -> Result<Remote> {
        Remote::through(helper_command()?, target)
    }

    pub fn through(command: Command, target: &Target) -> Result<Remote> {
        let (answer, child, to, out) = ask(command, &Ask::Hear(target.clone()))?;
        let (tx, from) = channel();
        // Holds the process from here on, so that it always ends.
        let remote = Remote { child, to: Some(to), from, open: None };
        if let Answer::Error(e) = answer {
            return Err(e);
        }
        std::thread::spawn(move || packets(out, |open, sound| tx.send((open, sound)).is_ok()));
        Ok(remote)
    }
}

fn packets(mut from: impl Read, mut hear: impl FnMut(Option<bool>, Vec<f32>) -> bool) {
    let mut head = [0u8; 5];
    while from.read_exact(&mut head).is_ok() {
        let samples = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        // More than a minute at once is no packet of ours.
        if samples > 48_000 * 2 * 60 {
            return;
        }
        let mut bytes = vec![0u8; samples * 2];
        if from.read_exact(&mut bytes).is_err() {
            return;
        }
        let sound = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32767.0).collect();
        if !hear(match head[4] { 0 => Some(false), 1 => Some(true), _ => None }, sound) {
            return;
        }
    }
}

impl Played for Remote {
    fn read(&mut self) -> Result<Vec<f32>> {
        match self.from.recv_timeout(MOMENT) {
            Ok((open, mut sound)) => {
                self.open = open;
                while let Ok((open, more)) = self.from.try_recv() {
                    self.open = open;
                    sound.extend(more);
                }
                Ok(sound)
            }
            Err(RecvTimeoutError::Timeout) => Ok(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => Err("the Meccha for Windows that listened has ended".into()),
        }
    }

    fn open(&self) -> Option<bool> {
        self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counts(i32);

    impl Played for Counts {
        fn read(&mut self) -> Result<Vec<f32>> {
            self.0 += 1;
            if self.0 > 3 { Err("over".into()) } else { Ok(vec![self.0 as f32 / 10.0; self.0 as usize * 2]) }
        }
        fn open(&self) -> Option<bool> {
            Some(self.0 != 2)
        }
    }

    #[test]
    fn sound_goes_through_the_pipe_as_it_is() {
        let mut pipe = Vec::new();
        send(Box::new(Counts(0)), &mut pipe, &std::sync::atomic::AtomicBool::new(false));
        let mut heard = Vec::new();
        packets(&pipe[..], |open, sound| {
            heard.push((open, sound.len(), (sound[0] * 10.0).round()));
            true
        });
        assert_eq!(heard, [(Some(true), 2, 1.0), (Some(false), 4, 2.0), (Some(true), 6, 3.0)]);
    }

    #[test]
    fn a_question_is_one_plain_line() {
        let line = |a: &Ask| serde_json::to_string(a).unwrap();
        assert_eq!(line(&Ask::Running), r#""running""#);
        assert_eq!(line(&Ask::Hear(Target::Everything)), r#"{"hear":"everything"}"#);
        assert_eq!(line(&Ask::Hear(Target::Program { name: "Edge".into(), pid: Some(7) })), r#"{"hear":{"program":{"name":"Edge","pid":7}}}"#);
        let mut out = Vec::new();
        serve(&b"nonsense\n"[..], &mut out);
        assert!(String::from_utf8(out).unwrap().contains("not understood"));
    }
}
