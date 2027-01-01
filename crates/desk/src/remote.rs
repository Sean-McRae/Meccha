//! The Windows desktop from outside Windows: one helper there stays open and
//! does what it is told, a line of JSON for each question and one for each
//! answer. The helper is Meccha for Windows when it is installed, else a
//! PowerShell that runs [`HELPER`].

use crate::{Act, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result, Screen, Sent, Step, Tree, Window, WindowDo};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Duration;

/// What starts a Meccha for Windows as the helper. An older one refuses it.
pub const FLAG: &str = "--desk-helper";

/// The helper for PowerShell.
const HELPER: &str = include_str!("helper.ps1");

const START: Duration = Duration::from_secs(40);
const ANSWER: Duration = Duration::from_secs(30);

/// Everything the trait [`Desk`] asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Ask {
    Screens,
    Windows,
    Tree { window: u64, most: usize },
    More { window: u64, ms: u64 },
    Node { id: String },
    Under { window: u64, x: i32, y: i32, until: String },
    Focus,
    Act { id: String, act: Act },
    Capture { area: Rect },
    Portrait { window: u64 },
    Glimpse { area: Rect },
    At { x: i32, y: i32 },
    Pointer,
    Person,
    Takes { window: u64, node: Option<String>, step: Step },
    Ready { window: u64, node: String },
    Deliver { window: u64, node: Option<String>, steps: Vec<Step> },
    Cursor { at: Option<(i32, i32)>, window: u64 },
    Input { steps: Vec<Step> },
    Window { id: u64, what: WindowDo },
    Open { name: String, args: Vec<String> },
    Clipboard,
    Copy { text: String },
    Own,
    Closed,
    Release,
}

fn value(v: impl Serialize) -> Result<Value> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn answer(desk: &mut dyn Desk, ask: Ask) -> Result<Value> {
    match ask {
        Ask::Screens => value(desk.screens()?),
        Ask::Windows => value(desk.windows()?),
        Ask::Tree { window, most } => value(desk.tree(window, most)?),
        Ask::More { window, ms } => value(desk.more(window, Duration::from_millis(ms))?),
        Ask::Node { id } => value(desk.node(&id)?),
        Ask::Under { window, x, y, until } => value(desk.under(window, x, y, &until)?),
        Ask::Focus => value(desk.focus()?),
        Ask::Act { id, act } => value(desk.act(&id, &act)?),
        Ask::Capture { area } => value(desk.capture(area)?),
        Ask::Portrait { window } => value(desk.portrait(window)?),
        Ask::Glimpse { area } => value(desk.glimpse(area)?),
        Ask::At { x, y } => value(desk.at(x, y)?),
        Ask::Pointer => value(desk.pointer()?),
        Ask::Person => value(desk.person()?),
        Ask::Takes { window, node, step } => value(desk.takes(window, node.as_deref(), &step)?),
        Ask::Ready { window, node } => value(desk.ready(window, &node)?),
        Ask::Deliver { window, node, steps } => value(desk.deliver(window, node.as_deref(), &steps)?),
        Ask::Cursor { at, window } => {
            desk.cursor(at, window);
            Ok(Value::Null)
        }
        Ask::Input { steps } => value(desk.input(&steps)?),
        Ask::Window { id, what } => value(desk.window(id, what)?),
        Ask::Open { name, args } => value(desk.open(&name, &args)?),
        Ask::Clipboard => value(desk.clipboard()?),
        Ask::Copy { text } => value(desk.set_clipboard(&text)?),
        Ask::Own => value(desk.own()),
        Ask::Closed => value(desk.closed()),
        Ask::Release => {
            desk.release();
            Ok(Value::Null)
        }
    }
}

/// Be the helper: answer until nobody asks any more, then let go of all.
pub fn serve(desk: &mut dyn Desk, from: impl BufRead, mut to: impl Write) {
    let mut say = |v: Value| writeln!(to, "{v}").and_then(|()| to.flush()).is_ok();
    if say(json!({"ok": "desk"})) {
        for line in from.lines().map_while(std::result::Result::ok).filter(|l| !l.trim().is_empty()) {
            let done = serde_json::from_str::<Ask>(line.trim_start_matches('\u{feff}')).map_err(|e| e.to_string()).and_then(|ask| answer(desk, ask));
            if !say(done.map_or_else(|e| json!({"error": e}), |v| json!({"ok": v}))) {
                break;
            }
        }
    }
    desk.release();
}

/// Be the helper of a Meccha on the other side of a pipe, until it ends.
#[cfg(windows)]
pub fn helper() -> ! {
    match crate::win::Windows::open() {
        Ok(mut desk) => serve(&mut desk, std::io::stdin().lock(), std::io::stdout()),
        Err(e) => println!("{}", json!({"error": e})),
    }
    std::process::exit(0)
}

/// The two ends of the pipe, and what ends the helper.
pub(crate) struct Link {
    to: Box<dyn Write + Send>,
    from: Receiver<String>,
    end: Box<dyn FnMut() + Send>,
}

impl Link {
    /// Once the helper says that it is ready.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn over(to: impl Write + Send + 'static, out: impl Read + Send + 'static, end: Box<dyn FnMut() + Send>) -> Result<Link> {
        Link::new(to, out, end).ready("the helper")
    }

    fn new(to: impl Write + Send + 'static, out: impl Read + Send + 'static, end: Box<dyn FnMut() + Send>) -> Link {
        let (tx, from) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(std::result::Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Link { to: Box::new(to), from, end }
    }

    fn ready(self, name: &str) -> Result<Link> {
        // Whatever else a program prints before it is ready.
        loop {
            match self.from.recv_timeout(START) {
                Ok(line) if line.trim_start_matches('\u{feff}').trim() == r#"{"ok":"desk"}"# => return Ok(self),
                Ok(line) if line.contains("\"error\"") => return Err(line),
                Ok(_) => {}
                Err(_) => return Err(format!("{name} does not serve as the helper")),
            }
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        (self.end)();
    }
}

type Starts = Box<dyn FnMut() -> Result<Link> + Send>;

pub struct Remote {
    link: Link,
    own: Option<Vec<u32>>,
    /// It works on a screen of the agent's own, and another helper can take
    /// over from one that is gone: the programs there go on.
    again: Option<Starts>,
    gone: bool,
}

impl Drop for Remote {
    fn drop(&mut self) {
        if !self.gone {
            let _ = self.ask::<Value>(&Ask::Release);
        }
    }
}

impl Remote {
    pub fn open() -> Result<Remote> {
        let mut why = String::new();
        for mut cmd in helpers() {
            match Remote::start(&mut cmd) {
                Ok(r) => return Ok(r),
                Err(e) => why = e,
            }
        }
        Err(format!("the Windows desktop cannot be reached from here: {why}. In WSL, programs of Windows must be allowed to start (interop in /etc/wsl.conf)"))
    }

    fn start(cmd: &mut Command) -> Result<Remote> {
        let name = cmd.get_program().to_string_lossy().into_owned();
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("{name}: {e}"))?;
        let (Some(to), Some(out)) = (child.stdin.take(), child.stdout.take()) else { return Err(format!("{name} has no pipes")) };
        let end = move || {
            let _ = child.kill();
            let _ = child.wait();
        };
        let mut link = Link::new(to, out, Box::new(end));
        if name.to_lowercase().contains("powershell") {
            // The whole script goes in first; nothing is put on the disk.
            let packed = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, HELPER);
            writeln!(link.to, "{packed}").map_err(|e| e.to_string())?;
        }
        Ok(Remote { link: link.ready(&name)?, own: None, again: None, gone: false })
    }

    /// The one on a screen of the agent's own, and how another is started.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn own(mut starts: Starts) -> Result<Remote> {
        Ok(Remote { link: starts()?, own: None, again: Some(starts), gone: false })
    }

    fn ask<T: DeserializeOwned>(&mut self, ask: &Ask) -> Result<T> {
        let line = serde_json::to_string(ask).map_err(|e| e.to_string())?;
        if let Some(starts) = self.again.as_mut().filter(|_| self.gone) {
            (self.link, self.own, self.gone) = (starts()?, None, false);
        }
        if writeln!(self.link.to, "{line}").and_then(|()| self.link.to.flush()).is_err() {
            return Err(self.ended());
        }
        let line = match self.link.from.recv_timeout(ANSWER) {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => {
                // A late answer would be taken for that of the next question.
                (self.link.end)();
                self.gone = true;
                return Err("Windows did not answer in time. Try again".into());
            }
            Err(RecvTimeoutError::Disconnected) => return Err(self.ended()),
        };
        let mut v: Value = serde_json::from_str(&line).map_err(|e| format!("the helper on Windows said something else: {e}"))?;
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            return Err(e.to_string());
        }
        serde_json::from_value(v["ok"].take()).map_err(|e| format!("the helper on Windows: {e}"))
    }

    fn ended(&mut self) -> String {
        self.gone = true;
        "the helper on Windows has ended. Try again".into()
    }
}

/// What can be the helper, the best first.
fn helpers() -> Vec<Command> {
    let mut out = Vec::new();
    let kind = std::env::var("MECCHA_DESK_HELPER").unwrap_or_default();
    let exe = std::env::var_os("MECCHA_WINDOWS_EXE").map(std::path::PathBuf::from).or_else(|| crate::which("meccha.exe"));
    if let Some(exe) = exe.filter(|_| kind != "powershell") {
        let mut c = Command::new(exe);
        c.args([FLAG, "wsl"]);
        out.push(c);
    }
    let shell = crate::which("powershell.exe").unwrap_or_else(|| "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe".into());
    let mut c = Command::new(shell);
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-MTA", "-ExecutionPolicy", "Bypass", "-Command"]);
    c.arg("$t=[Console]::In.ReadLine();& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($t))))");
    out.push(c);
    #[cfg(windows)]
    for c in &mut out {
        use std::os::windows::process::CommandExt;
        // No console window of its own.
        c.creation_flags(0x0800_0000);
    }
    out
}

impl Desk for Remote {
    fn kind(&self) -> &'static str {
        "Windows"
    }
    fn sole(&self) -> Option<bool> {
        self.again.is_some().then_some(false)
    }
    fn screens(&mut self) -> Result<Vec<Screen>> {
        self.ask(&Ask::Screens)
    }
    fn windows(&mut self) -> Result<Vec<Window>> {
        self.ask(&Ask::Windows)
    }
    fn tree(&mut self, window: u64, most: usize) -> Result<Tree> {
        self.ask(&Ask::Tree { window, most })
    }
    fn more(&mut self, window: u64, most: Duration) -> Result<usize> {
        // The PowerShell helper has no such word: it has read what it could.
        Ok(self.ask::<Option<usize>>(&Ask::More { window, ms: most.as_millis() as u64 }).ok().flatten().unwrap_or(0))
    }
    fn node(&mut self, id: &str) -> Result<Option<Node>> {
        self.ask(&Ask::Node { id: id.into() })
    }
    fn under(&mut self, window: u64, x: i32, y: i32, until: &str) -> Result<Option<Vec<Node>>> {
        self.ask(&Ask::Under { window, x, y, until: until.into() })
    }
    fn focus(&mut self) -> Result<Focus> {
        self.ask(&Ask::Focus)
    }
    fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        self.ask(&Ask::Act { id: id.into(), act: act.clone() })
    }
    fn capture(&mut self, area: Rect) -> Result<Picture> {
        self.ask(&Ask::Capture { area })
    }
    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        self.ask(&Ask::Portrait { window })
    }
    fn glimpse(&mut self, area: Rect) -> Result<Vec<u8>> {
        self.ask(&Ask::Glimpse { area })
    }
    fn at(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        self.ask(&Ask::At { x, y })
    }
    fn pointer(&mut self) -> Result<Pointer> {
        self.ask(&Ask::Pointer)
    }
    fn person(&mut self) -> Result<Person> {
        self.ask(&Ask::Person)
    }
    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        self.ask(&Ask::Takes { window, node: node.map(Into::into), step: step.clone() })
    }
    fn ready(&mut self, window: u64, node: &str) -> Result<()> {
        self.ask(&Ask::Ready { window, node: node.into() })
    }
    fn deliver(&mut self, window: u64, node: Option<&str>, steps: &[Step]) -> Result<()> {
        self.ask(&Ask::Deliver { window, node: node.map(Into::into), steps: steps.to_vec() })
    }
    fn cursor(&mut self, at: Option<(i32, i32)>, window: u64) {
        let _ = self.ask::<Value>(&Ask::Cursor { at, window });
    }
    fn input(&mut self, steps: &[Step]) -> Result<()> {
        self.ask(&Ask::Input { steps: steps.to_vec() })
    }
    fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
        self.ask(&Ask::Window { id, what })
    }
    fn open(&mut self, name: &str, args: &[String]) -> Result<()> {
        self.ask(&Ask::Open { name: name.into(), args: args.to_vec() })
    }
    fn clipboard(&mut self) -> Result<String> {
        self.ask(&Ask::Clipboard)
    }
    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        self.ask(&Ask::Copy { text: text.into() })
    }
    fn own(&mut self) -> Vec<u32> {
        if self.own.is_none() {
            self.own = self.ask(&Ask::Own).ok();
        }
        self.own.clone().unwrap_or_default()
    }
    fn closed(&mut self) -> Option<String> {
        self.ask(&Ask::Closed).unwrap_or(None)
    }
    fn release(&mut self) {
        let _ = self.ask::<Value>(&Ask::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_one_plain_line() {
        let line = |a: &Ask| serde_json::to_string(a).unwrap();
        assert_eq!(line(&Ask::Windows), r#"{"do":"windows"}"#);
        assert_eq!(line(&Ask::Act { id: "4.2".into(), act: Act::Set("x\ny".into()) }), r#"{"do":"act","id":"4.2","act":{"set":"x\ny"}}"#);
        assert_eq!(line(&Ask::Act { id: "4".into(), act: Act::Press }), r#"{"do":"act","id":"4","act":"press"}"#);
        assert_eq!(line(&Ask::Window { id: 7, what: WindowDo::Move { x: 1, y: 2 } }), r#"{"do":"window","id":7,"what":{"move":{"x":1,"y":2}}}"#);
        let back: Ask = serde_json::from_str(r#"{"do":"tree","window":5,"most":10}"#).unwrap();
        assert_eq!(back, Ask::Tree { window: 5, most: 10 });
    }
}
