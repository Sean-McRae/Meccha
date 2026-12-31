//! A key or a button that Meccha holds down, the person's own or one handed to
//! a window, is let go also when Meccha is killed: a second Meccha knows what
//! is held, and lets go of it once the first one says nothing more. (On X11 `x11::keeper` does this
//! and more.)

use crate::Step;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Command, Stdio};

/// How the second one is started.
pub const FLAG: &str = "--desk-keeper";

/// What has to be done when Meccha is gone. `window`: where it was handed to;
/// 0: with the person's own mouse and keyboard. `at`: where a button went
/// down there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Owed {
    window: u64,
    at: (i32, i32),
    steps: Vec<Step>,
}

pub(crate) struct Keeper {
    child: Child,
    to: Option<ChildStdin>,
    said: Owed,
}

/// This program, where it is Meccha: another that carries this crate has no
/// such modes. `named`: where the tests say which one it is.
pub(crate) fn meccha(named: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(named).map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok().filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("meccha") && !n.to_string_lossy().contains('-'))))
}

impl Keeper {
    pub(crate) fn start() -> Option<Keeper> {
        let mut cmd = Command::new(meccha("MECCHA_DESK_KEEPER")?);
        cmd.arg(FLAG).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        // What ends Meccha with all it started does not end this one.
        #[cfg(windows)]
        let child = {
            use std::os::windows::process::CommandExt;
            const QUIET: u32 = 0x0800_0000;
            const APART: u32 = 0x0100_0000;
            cmd.creation_flags(QUIET | APART).spawn().or_else(|_| cmd.creation_flags(QUIET).spawn())
        };
        #[cfg(unix)]
        let child = {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0).spawn()
        };
        let mut child = child.ok()?;
        let to = child.stdin.take();
        Some(Keeper { child, to, said: Owed::default() })
    }

    /// This is held down now, in the order it was pressed.
    pub(crate) fn holds(&mut self, window: u64, at: (i32, i32), held: &[Step]) {
        let steps: Vec<Step> = held.iter().rev().filter_map(let_go).collect();
        let owed = if steps.is_empty() { Owed::default() } else { Owed { window, at, steps } };
        if owed == self.said {
            return;
        }
        if let (Some(to), Ok(line)) = (&mut self.to, serde_json::to_string(&owed)) {
            let _ = to.write_all(format!("{line}\n").as_bytes()).and_then(|()| to.flush());
        }
        self.said = owed;
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.holds(0, (0, 0), &[]);
        self.to = None;
        let _ = self.child.wait();
    }
}

fn let_go(step: &Step) -> Option<Step> {
    match step {
        Step::Down { button, count } => Some(Step::Up { button: *button, count: *count }),
        Step::Press { key } => Some(Step::Let { key: key.clone() }),
        _ => None,
    }
}

/// What is owed when nobody says anything more: the last whole line.
fn owed(from: impl BufRead) -> Owed {
    from.lines().map_while(Result::ok).filter_map(|line| serde_json::from_str(&line).ok()).last().unwrap_or_default()
}

/// Be the second one, until the first has ended.
pub fn run() {
    #[cfg(unix)]
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM] {
        // SAFETY: nothing but a word to the system.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let owed = owed(std::io::stdin().lock());
    if owed.steps.is_empty() {
        return;
    }
    #[cfg(windows)]
    let desk = crate::open(&crate::Backend::Windows);
    #[cfg(target_os = "macos")]
    let desk = crate::open(&crate::Backend::MacOs);
    #[cfg(any(windows, target_os = "macos"))]
    if let Ok(mut desk) = desk {
        if owed.window != 0 {
            let _ = desk.mend(owed.window, owed.at, &owed.steps);
            return;
        }
        let mut steps = owed.steps;
        // A button is let go where the pointer is.
        if let Some(at) = desk.pointer().ok().filter(|_| cfg!(target_os = "macos") && steps.iter().any(|s| matches!(s, Step::Up { .. }))) {
            steps.insert(0, Step::Move { x: at.x, y: at.y });
        }
        let _ = desk.input(&steps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Button;

    #[test]
    fn the_last_word_is_what_is_owed() {
        let held = [Step::Press { key: "shift".into() }, Step::Down { button: Button::Left, count: 1 }];
        let owes = Owed { window: 7, at: (3, 4), steps: held.iter().rev().filter_map(let_go).collect() };
        assert_eq!(owes.steps, [Step::Up { button: Button::Left, count: 1 }, Step::Let { key: "shift".into() }]);
        let line = serde_json::to_string(&owes).unwrap();
        assert_eq!(owed(format!("{{}}\n{line}\n").as_bytes()), owes);
        // Killed in the middle of a word: the one before it counts.
        assert_eq!(owed(format!("{line}\n{{\"window").as_bytes()), owes);
        assert!(owed(format!("{line}\n{}\n", serde_json::to_string(&Owed::default()).unwrap()).as_bytes()).steps.is_empty() && owed(&b""[..]).steps.is_empty());
    }
}
