//! The person writes while hands are at work: what goes on ends at the next
//! place where nothing is left half done, and the answer says how far it came.
//! A drag has no such place. It stands still where it is, the button down, and
//! the agent says what becomes of it: go on, put back, drop. Nobody saying so,
//! it is put back.

use super::*;

/// How long a drag may stand still, and how much of one is done to its end.
const HANGS: Duration = Duration::from_secs(30);
pub(super) const NEARLY: u64 = 150;

/// The person wrote: so an error begins that says how far a step came.
pub(super) const HELD: &str = "the person wrote";

/// A drag between its two ends.
#[derive(Clone)]
pub(super) struct Hung {
    session: String,
    window: Window,
    start: (i32, i32),
    end: (i32, i32),
    /// Their names.
    from: String,
    to: String,
    /// How long it takes, in ms.
    ms: u64,
    /// How the window looked before.
    look: Vec<u8>,
    pub(super) since: Instant,
    shared: bool,
}

/// "3 to 9", "3", "" of the steps from `i` on.
fn left(i: usize, all: usize, going: bool) -> String {
    match all.saturating_sub(i) {
        _ if going => "what follows was not begun".into(),
        0 => String::new(),
        1 => format!("step {all} was not begun"),
        _ => format!("steps {} to {all} were not begun", i + 1),
    }
}

/// How the answer begins when the hands were held. `how`: how far step `i`
/// came, if it was begun; none: it was not.
pub(super) fn held(how: Option<String>, i: usize, all: usize, going: bool) -> String {
    let several = going || all > 1;
    let mut parts: Vec<String> = Vec::new();
    match how {
        Some(how) => {
            parts.push(sentence(&if several { format!("step {}: {how}", i + 1) } else { how }));
            parts.push(sentence(&left(i + 1, all, going)));
        }
        None if several => parts.push(sentence(&left(i, all, going))),
        None => parts.push("Nothing was done.".into()),
    }
    parts.retain(|p| p != ".");
    format!("Held: the person wrote. {}\nEvery key is let go. Read what they wrote first; how things look now: state or screenshot.\n", parts.join(" "))
}

impl Hands {
    /// Have a control do something itself. Whether anything was done is kept,
    /// for whoever is held in the middle.
    pub(super) fn tell(&mut self, id: &str, act: &Act) -> Result<bool> {
        let done = self.desk.act(id, act)?;
        self.acted |= done && !matches!(act, Act::Focus | Act::Show | Act::Mark);
        Ok(done)
    }

    /// Let go of what is held down, except for a drag that stands still.
    pub(super) fn loose(&mut self) {
        if self.hung.is_none() {
            self.desk.release();
        }
    }

    /// Press at one place, move, let go at another.
    pub(super) fn drag(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let mut from = self.place(run, step, (&["target", "from", "index", "element"], "x", "y"), Want::Any)?.ok_or("drag needs where from (target, or x and y) and where to (to, or to_x and to_y)")?;
        self.allowed(run, &from.window.clone(), step)?;
        let mut to = self.place(run, step, (&["to"], "to_x", "to_y"), Want::Any)?.ok_or("drag needs where to: to (an [index] or a description), or to_x and to_y")?;
        self.allowed(run, &to.window.clone(), step)?;
        if !run.shared && to.window.id != from.window.id {
            return Err(SHARED.into());
        }
        let end = if to.window.id == from.window.id && to.line.is_none() { to.point.unwrap_or_default() } else { self.reach(run, &mut to)? };
        let start = self.reach(run, &mut from)?;
        self.glide(run, start.0, start.1, 6, 2)?;
        self.pause(run, 30)?;
        let name = |hands: &Self, p: &Place, or: &str| p.line.as_ref().map_or_else(|| or.to_string(), |l| hands.brief(l));
        let h = Hung {
            session: run.ask.session.clone(),
            from: name(self, &from, "from there"),
            to: name(self, &to, "there"),
            look: self.glance(&from.window),
            window: from.window,
            start,
            end,
            ms: (num(step, "seconds").unwrap_or(0.3) * 1_000.0).max(0.0) as u64,
            since: Instant::now(),
            shared: run.shared,
        };
        self.send(run, &[Step::Down { button: Button::Left, count: 1 }])?;
        run.dragging = true;
        // The first few pixels tell the program that this is a drag.
        let nudge = |a: i32, b: i32| a + (b - a).signum() * 6.min((b - a).abs());
        let (x, y) = (nudge(start.0, end.0), nudge(start.1, end.1));
        let begun = self.pause(run, 80).and_then(|()| self.glide(run, x, y, 3, 12));
        self.along(run, h, begun)
    }

    /// The rest of the way of a drag, and what becomes of one that is broken
    /// off.
    fn along(&mut self, run: &mut Run, mut h: Hung, begun: Result<()>) -> Result<String> {
        let (x, y) = h.end;
        let far = (x - h.start.0).abs().max((y - h.start.1).abs());
        let steps = (far / 12).clamp(12, 60);
        let done = begun.and_then(|()| {
            run.tail = Some(NEARLY - 30);
            let done = self.glide(run, x, y, steps, (h.ms / steps as u64).max(3)).and_then(|()| {
                // It is as good as done.
                run.nearly = true;
                self.pause(run, NEARLY - 30)?;
                self.send(run, &[Step::Up { button: Button::Left, count: 1 }])
            });
            (run.tail, run.nearly) = (None, false);
            done
        });
        match done {
            Ok(()) => {
                run.dragging = false;
                Ok(format!("Dragged {} to {}", h.from, h.to))
            }
            // Nothing was pressed yet.
            Err(e) if matches!(e.as_str(), SHARED | AGAIN | MOVED) => Err(e),
            Err(e) if e == HELD && !h.shared && !run.within => {
                let part = |a: (i32, i32), b: (i32, i32)| (((a.0 - b.0) as f64).powi(2) + ((a.1 - b.1) as f64).powi(2)).sqrt();
                let way = (part(self.own, h.start) / part(h.end, h.start).max(1.0) * 100.0).round().min(100.0);
                h.since = Instant::now();
                let what = if h.from == "from there" { "what I dragged".to_string() } else { h.from.clone() };
                let to = if h.to == "there" { "the place it goes to".to_string() } else { h.to.clone() };
                let said = format!("{HELD}. I hold {what}, {way} % of the way to {to}, the button still down. Say what becomes of it: {{\"action\":\"drag\",\"do\":\"go on\"}}, \"put back\" or \"drop\". After {} s it is put back", HANGS.as_secs());
                self.hung = Some(h);
                Err(said)
            }
            Err(e) => {
                let back = self.back_again(&h);
                run.dragging = false;
                Err(format!("{e}. {back}"))
            }
        }
    }

    /// What becomes of a drag that stands still. None: the step is no such
    /// word.
    pub(super) fn onward(&mut self, run: &mut Run, step: &Value) -> Option<Result<String>> {
        let how = word(step, "do").filter(|_| action(step) == "drag")?.trim().to_lowercase();
        if !self.hung.as_ref().is_some_and(|h| h.session == run.ask.session) {
            return Some(Err("no drag is held: drag from a place to another".into()));
        }
        let h = self.hung.take()?;
        Some(match how.as_str() {
            "put back" | "back" => Ok(self.back_again(&h)),
            "go on" | "continue" | "drop" => {
                if let Err(e) = self.allowed(run, &h.window, step) {
                    let back = self.back_again(&h);
                    return Some(Err(format!("{e}. {back}")));
                }
                let there = self.desk.windows().unwrap_or_default().into_iter().any(|w| w.id == h.window.id && w.rect == h.window.rect);
                if !there {
                    let back = self.back_again(&h);
                    return Some(Err(format!("{} has moved since, so nothing was dropped. {back}", h.window.program)));
                }
                run.dragging = true;
                let done = if how == "drop" {
                    let done = self.send(run, &[Step::Up { button: Button::Left, count: 1 }]).map(|()| format!("Dropped {} where it was held", h.from));
                    run.dragging = false;
                    done
                } else {
                    self.along(run, h, Ok(()))
                };
                self.loose();
                self.did = Some(Instant::now());
                done
            }
            _ => {
                self.hung = Some(h);
                Err("a drag that is held can \"go on\", be \"put back\" or \"drop\"".into())
            }
        })
    }

    /// A drag ends without anything being dropped on the way: Esc where that
    /// can only mean the drag, and back to where it began in any case, since
    /// nobody can know whether Esc was heeded.
    fn back_again(&mut self, h: &Hung) -> String {
        let all = self.desk.windows().unwrap_or_default();
        let Some(w) = all.iter().find(|w| w.id == h.window.id).cloned() else {
            self.desk.release();
            return "The window it was dragged in is gone".into();
        };
        let person = self.desk.pointer().ok().filter(|p| h.shared && !p.hidden);
        let put = |hands: &mut Hands, step: Step| {
            if h.shared {
                hands.ours = Some(Instant::now());
                hands.desk.input(&[step])
            } else {
                hands.desk.deliver(w.id, None, &[step])
            }
        };
        // Esc would close a question.
        let asks = all.iter().any(|o| o.pid == w.pid && o.blocked);
        let esc = !asks && (h.shared || matches!(self.desk.takes(w.id, None, &Step::Press { key: "esc".into() }), Ok(Sent::Yes)));
        let moved = differing(&h.look, &self.glance(&w)) > 2;
        let mut ended = false;
        if esc {
            let _ = put(self, Step::Press { key: "esc".into() });
            let _ = put(self, Step::Let { key: "esc".into() });
            std::thread::sleep(Duration::from_millis(50));
            ended = moved && differing(&h.look, &self.glance(&w)) <= 2;
        }
        let (x, y) = (h.start.0 + w.rect.x - h.window.rect.x, h.start.1 + w.rect.y - h.window.rect.y);
        let mut went = put(self, Step::Move { x, y });
        std::thread::sleep(Duration::from_millis(20));
        went = went.and(put(self, Step::Up { button: Button::Left, count: 1 }));
        self.desk.release();
        if let Some(p) = person {
            let _ = put(self, Step::Move { x: p.x, y: p.y });
        } else {
            self.own = (x, y);
        }
        std::thread::sleep(Duration::from_millis(60));
        let same = differing(&h.look, &self.glance(&w)) <= 2;
        let how = match (ended, esc) {
            _ if went.is_err() => "it could not be taken back to where it began: look what became of it",
            (true, _) => "Esc ended it",
            (_, true) => "Esc was pressed, then the pointer went back to where it began and let go there",
            _ => "the pointer went back to where it began and let go there",
        };
        format!("The drag was put back: {how}. The window looks {}", if same { "as before it" } else { "different from before it: look" })
    }

    /// A drag of this session that stands still, or of any, is put back; its
    /// next answer tells.
    pub(super) fn unhang(&mut self, session: Option<&str>, why: &str) {
        if let Some(h) = self.hung.take_if(|h| session.is_none_or(|s| s == h.session)) {
            let back = self.back_again(&h);
            self.later.push((h.session, format!("The drag you held has ended: {why}. {back}.\n")));
        }
    }

    /// What became of it since, for the answer.
    pub(super) fn meanwhile(&mut self, session: &str) -> String {
        let (told, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.later).into_iter().partition(|(s, _)| s == session);
        self.later = rest;
        told.into_iter().map(|(_, what)| what).collect()
    }

    /// Between the calls: nobody has said what becomes of it.
    pub(super) fn hangs(&mut self) {
        if self.hung.as_ref().is_some_and(|h| h.since.elapsed() > HANGS) {
            self.unhang(None, "you said nothing of it for 30 s");
        }
    }

    /// The agent of this session is gone or was stopped.
    pub fn put_down(&mut self, session: &str, why: &str) {
        self.unhang(Some(session), why);
    }
}
