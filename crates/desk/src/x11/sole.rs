//! On a screen of the agent's own the display's one pointer and keyboard are
//! the agent's: what it does goes the way it would for a person, and no
//! window has to be spared.

use super::*;

impl X11 {
    pub(crate) fn own(place: Arc<crate::own::Place>) -> Result<X11> {
        let mut x = Self::with(Conn::open_with(&place.display, Some(&place.cookie))?, &place.display)?;
        x.own = vec![std::process::id()];
        x.sole = Some(place);
        Ok(x)
    }

    pub(super) fn is_sole(&self) -> bool {
        self.sole.is_some()
    }

    /// Who names the controls here.
    pub(super) fn names(&self) -> Result<Atspi> {
        match &self.sole {
            Some(place) => Atspi::on(crate::bus::Bus::open(place.bus.as_deref().ok_or("no bus")?)?),
            None => Atspi::open(),
        }
    }

    pub(super) fn again(&self) -> Result<Conn> {
        Conn::open_with(&self.display, self.sole.as_ref().map(|p| p.cookie.as_slice()))
    }

    /// A menu or a list that no window manager looks after.
    fn loose(&mut self, window: u32) -> bool {
        self.c.ask(3, 0, &[window]).is_ok_and(|a| a[27] == 1)
    }

    /// Whether a click at this place would not reach the window.
    fn hides(&mut self, window: u64, x: i32, y: i32) -> bool {
        match Desk::at(self, x, y) {
            Ok(Some(w)) => w != window && !(w >> 21 == window >> 21 && self.loose(w as u32)),
            _ => false,
        }
    }

    pub(super) fn takes_alone(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        if !matches!(step, Step::Text { .. } | Step::Press { .. }) || !self.held.is_empty() {
            return Ok(Sent::Yes);
        }
        let letters = match step {
            Step::Press { key } => key.chars().count() == 1,
            _ => true,
        };
        let Some(id) = node else {
            if letters && self.tree(window, 2_000).is_ok_and(|t| t.nodes.iter().any(|n| n.focused && n.secret)) {
                return Err("the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on".into());
            }
            return Ok(Sent::Yes);
        };
        let has = |x: &mut Self| x.node(id).ok().flatten().is_none_or(|n| n.focused);
        if has(self) {
            return Ok(Sent::Yes);
        }
        self.comes_up(window)?;
        let _ = self.act(id, &Act::Focus);
        let end = Instant::now() + Duration::from_millis(250);
        while Instant::now() < end {
            if has(self) {
                return Ok(Sent::Yes);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        // A click gives it the keyboard.
        Ok(Sent::No)
    }

    fn comes_up(&mut self, window: u64) -> Result<()> {
        if self.active() as u64 != window && !self.loose(window as u32) {
            self.window(window, WindowDo::Focus)?;
        }
        Ok(())
    }

    pub(super) fn alone_in(&mut self, window: u64, steps: &[Step]) -> Result<()> {
        for step in steps {
            match step {
                Step::Move { x, y } if self.down.is_empty() && self.hides(window, *x, *y) => self.window(window, WindowDo::Focus)?,
                Step::Down { .. } if self.down.is_empty() => self.comes_up(window)?,
                Step::Press { .. } | Step::Text { .. } if self.held.is_empty() => self.comes_up(window)?,
                _ => {}
            }
            self.input(std::slice::from_ref(step))?;
        }
        Ok(())
    }
}
