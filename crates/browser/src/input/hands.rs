//! The hands hold at once when the person writes while the agent works. What
//! goes on ends where it is, and the agent, who reads the new words next,
//! decides how it goes on: a list ends between two steps, a text between two
//! letters, a wait at once; keys held down are let go; a drag stands still
//! with the button down ([`super::drag`]). None of that is an error, and the
//! answer says how far it came.

use super::super::daemon_state::DaemonState;
use super::drag::{Drag, Grip};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// How the answer begins of what was held.
pub const HELD: &str = "Held: the person wrote.";

/// How long a drag stands before it is put back by itself.
pub const STANDS: Duration = Duration::from_secs(30);

/// A key that was pressed and not let go.
struct Key {
    who: String,
    name: String,
    /// The parameters of the `key_up` that lets it go.
    up: Map<String, Value>,
}

pub(super) struct Standing {
    id: u64,
    who: String,
    drag: Drag,
}

#[derive(Default)]
struct Of {
    /// Whose call runs. All of a browser's calls run one after another.
    now: Option<String>,
    /// Whose person has written while a call of theirs goes on.
    wrote: HashSet<String>,
    /// Who has heard from a colleague while a call of theirs goes on. That
    /// ends only what merely waits.
    called: HashSet<String>,
    keys: Vec<Key>,
    /// The buttons that calls pressed and left down, and whose. Each agent
    /// may have one, in a page of its own.
    buttons: Vec<(String, Grip)>,
    stands: Vec<Standing>,
    /// What happened by itself, for whom.
    told: Vec<(String, String)>,
    count: u64,
}

#[derive(Default)]
pub struct Hands {
    of: Mutex<Of>,
    bell: Notify,
}

/// While this lives, the call that runs is this client's.
pub struct Turn(Arc<Hands>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.of.lock().unwrap().now = None;
    }
}

/// While this lives, a client waits for the answer of its call.
pub struct Asks(Arc<Hands>, String);

impl Asks {
    /// The person has written to it: what its call does is held.
    pub fn hold(&self) {
        self.0.of.lock().unwrap().wrote.insert(self.1.clone());
        self.0.bell.notify_waiters();
    }

    /// A colleague has written to it or is done: its call stops waiting.
    pub fn call(&self) {
        self.0.of.lock().unwrap().called.insert(self.1.clone());
        self.0.bell.notify_waiters();
    }
}

impl Drop for Asks {
    fn drop(&mut self) {
        let mut of = self.0.of.lock().unwrap();
        of.wrote.remove(&self.1);
        of.called.remove(&self.1);
    }
}

/// The one of them that is meant, taken out.
fn taken<T>(all: &mut Vec<T>, which: impl Fn(&T) -> bool) -> Option<T> {
    let at = all.iter().position(which)?;
    Some(all.remove(at))
}

impl Hands {
    pub fn asks(self: &Arc<Self>, who: &str) -> Asks {
        Asks(self.clone(), who.to_string())
    }

    pub fn begin(self: &Arc<Self>, who: &str) -> Turn {
        self.of.lock().unwrap().now = Some(who.to_string());
        Turn(self.clone())
    }

    /// Whether what goes on now is to end where it is.
    pub fn held(&self) -> bool {
        let of = self.of.lock().unwrap();
        of.now.as_ref().is_some_and(|who| of.wrote.contains(who))
    }

    pub async fn until_held(&self) {
        self.until(|| self.held()).await
    }

    /// Until this call is to wait no longer, because a colleague called.
    pub async fn until_called(&self) {
        self.until(|| {
            let of = self.of.lock().unwrap();
            of.now.as_ref().is_some_and(|who| of.called.contains(who))
        })
        .await
    }

    async fn until(&self, so: impl Fn() -> bool) {
        loop {
            let bell = self.bell.notified();
            tokio::pin!(bell);
            // Before it is asked: what comes in between is heard.
            bell.as_mut().enable();
            if so() {
                return;
            }
            bell.await;
        }
    }

    /// Sleeps that long, or until the hands are held: whether they are.
    pub async fn nap(&self, long: Duration) -> bool {
        tokio::select! {
            biased;
            () = self.until_held() => true,
            () = tokio::time::sleep(long) => false,
        }
    }

    fn whose(of: &Of) -> String {
        of.now.clone().unwrap_or_default()
    }

    pub(super) fn key_down(&self, name: &str, up: Map<String, Value>) {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        of.keys.retain(|k| k.name != name);
        of.keys.push(Key { who, name: name.to_string(), up });
    }

    pub(super) fn key_up(&self, name: &str) {
        self.of.lock().unwrap().keys.retain(|k| k.name != name);
    }

    /// The keys the client of this call holds down: their names, and what
    /// lets them go.
    pub fn take_keys(&self) -> Vec<(String, Map<String, Value>)> {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        let (mine, others) = std::mem::take(&mut of.keys).into_iter().partition(|k| k.who == who);
        of.keys = others;
        mine.into_iter().map(|k| (k.name, k.up)).collect()
    }

    pub(super) fn button_down(&self, grip: Grip) {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        of.buttons.retain(|(whose, _)| *whose != who);
        of.buttons.push((who, grip));
    }

    /// Where the pointer has gone with the button down.
    pub(super) fn button_at(&self, x: f64, y: f64) {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        if let Some((_, grip)) = of.buttons.iter_mut().find(|(whose, _)| *whose == who) {
            grip.at = (x, y);
        }
    }

    pub(super) fn button_up(&self) {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        of.buttons.retain(|(whose, _)| *whose != who);
    }

    /// The button this client left down, so that it can stand.
    pub(super) fn take_button(&self) -> Option<Grip> {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        taken(&mut of.buttons, |(whose, _)| *whose == who).map(|(_, grip)| grip)
    }

    /// From here on `drag` stands still, until the agent says what becomes of
    /// it, or for [`STANDS`].
    pub(super) fn stand(self: &Arc<Self>, state: &Arc<DaemonState>, drag: Drag) {
        let id = {
            let mut of = self.of.lock().unwrap();
            of.count += 1;
            let (id, who) = (of.count, Self::whose(&of));
            of.stands.push(Standing { id, who, drag });
            id
        };
        let (hands, state) = (self.clone(), state.clone());
        tokio::spawn(async move {
            tokio::time::sleep(STANDS).await;
            hands.back(&state, |s| s.id == id, &format!("after {} s", STANDS.as_secs())).await;
        });
    }

    /// The drag of this client that stands.
    pub(super) fn take(&self) -> Option<Drag> {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        taken(&mut of.stands, |s| s.who == who).map(|s| s.drag)
    }

    /// Whether anything is down for `who`: a key, a button, a drag that stands.
    pub fn holds(&self, who: &str) -> bool {
        let of = self.of.lock().unwrap();
        of.keys.iter().any(|k| k.who == who) || of.buttons.iter().any(|(whose, _)| whose == who) || of.stands.iter().any(|s| s.who == who)
    }

    /// `who` is told that with its next answer.
    pub fn tell(&self, who: &str, what: String) {
        self.of.lock().unwrap().told.push((who.to_string(), what));
    }

    /// Where the drag of `who` that stands would let go, by what is said to
    /// it: `(x1, y1, x2, y2)`.
    pub fn stands(&self, who: &str, word: &str) -> Option<[f64; 4]> {
        let of = self.of.lock().unwrap();
        of.stands.iter().find(|s| s.who == who).map(|s| s.drag.leads(word))
    }

    /// Why an act of this client's is not done now: a drag of its own stands.
    pub(crate) fn in_the_way(&self) -> Option<String> {
        let of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        of.stands.iter().find(|s| s.who == who && !s.drag.by_hand()).map(|s| format!("{} Nothing else was done", s.drag.told()))
    }

    /// The agent goes on by itself with a button it had pressed itself.
    pub(crate) fn goes_on_by_hand(&self) {
        let mut of = self.of.lock().unwrap();
        let who = Self::whose(&of);
        if let Some(s) = taken(&mut of.stands, |s| s.who == who && s.drag.by_hand()) {
            of.buttons.push((who, s.drag.let_be()));
        }
    }

    /// Puts back what stands for `who` without the agent having said so.
    pub async fn put_back(self: &Arc<Self>, state: &Arc<DaemonState>, who: &str, why: &str) {
        self.back(state, |s| s.who == who, why).await;
    }

    async fn back(&self, state: &Arc<DaemonState>, which: impl Fn(&Standing) -> bool, why: &str) {
        let found = taken(&mut self.of.lock().unwrap().stands, |s| which(s));
        let Some(mut s) = found else { return };
        let said = s.drag.put_back_awake(state).await;
        self.tell(&s.who, format!("(the drag that stood still was put back by itself {why}: {said})"));
    }

    /// What happened by itself since `who` was last answered.
    pub fn told(&self, who: &str) -> Vec<String> {
        let mut of = self.of.lock().unwrap();
        let (mine, others) = std::mem::take(&mut of.told).into_iter().partition(|(whose, _)| whose == who);
        of.told = others;
        let mine: Vec<(String, String)> = mine;
        mine.into_iter().map(|(_, text)| text).collect()
    }
}

/// How far a list of steps came. `part`: what is to say of the step after
/// those `done`, where it was ended on its way.
pub fn list_told(done: usize, part: Option<&str>, all: usize) -> String {
    let steps = |from: usize, to: usize| if from == to { format!("{from}") } else { format!("{from} to {to}") };
    let mut said = Vec::new();
    if done > 0 {
        said.push(format!("{} {} done", if done == 1 { "step" } else { "steps" }, steps(1, done)));
    }
    if let Some(part) = part {
        said.push(format!("step {} ended on its way ({})", done + 1, part.trim().trim_end_matches('.')));
    }
    let next = done + usize::from(part.is_some()) + 1;
    if next <= all {
        let name = if said.is_empty() { if next == all { "step " } else { "steps " } } else { "" };
        said.push(format!("{name}{} not begun", steps(next, all)));
    }
    let said = said.join(", ");
    format!("{HELD} {}{}.", said[..1].to_uppercase(), &said[1..])
}

/// What a step says of itself, where it was ended on its way.
pub fn part_of(said: &str) -> Option<&str> {
    said.strip_prefix(HELD).map(str::trim)
}

/// The keys that were let go, for the answer.
pub fn let_go_told(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("The key {one} was held down and was let go."),
        many => format!("The keys {} were held down and were let go.", many.join(", ")),
    }
}

/// How much of a text was typed.
pub fn typed_told(typed: usize, of: usize) -> String {
    format!("{HELD} {typed} of {of} characters typed.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_says_how_far_it_came() {
        assert_eq!(list_told(3, None, 9), "Held: the person wrote. Steps 1 to 3 done, 4 to 9 not begun.");
        assert_eq!(list_told(1, None, 2), "Held: the person wrote. Step 1 done, 2 not begun.");
        assert_eq!(list_told(0, None, 9), "Held: the person wrote. Steps 1 to 9 not begun.");
        assert_eq!(list_told(0, None, 1), "Held: the person wrote. Step 1 not begun.");
        let typed = typed_told(12, 40);
        assert_eq!(list_told(2, part_of(&typed), 4), "Held: the person wrote. Steps 1 to 2 done, step 3 ended on its way (12 of 40 characters typed), 4 not begun.");
        assert_eq!(list_told(0, Some("nothing was picked up."), 1), "Held: the person wrote. Step 1 ended on its way (nothing was picked up).");
        assert_eq!(part_of("Typed 'x'"), None);
    }

    #[tokio::test]
    async fn only_whose_person_wrote_is_held() {
        let hands = Arc::new(Hands::default());
        let (ada, eve) = (hands.asks("ada"), hands.asks("eve"));
        let turn = hands.begin("ada");
        eve.hold();
        assert!(!hands.nap(Duration::from_millis(20)).await);
        let at = std::time::Instant::now();
        let (held, ()) = tokio::join!(hands.nap(Duration::from_secs(20)), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            ada.hold();
        });
        assert!(held && at.elapsed() < Duration::from_secs(5));
        drop(turn);
        assert!(!hands.held());
        // It wrote while its call waited for its turn.
        let _turn = hands.begin("eve");
        assert!(hands.held());
        drop(eve);
        assert!(!hands.held());
    }

    #[test]
    fn keys_are_let_go_by_whom_they_are() {
        let hands = Arc::new(Hands::default());
        let turn = hands.begin("ada");
        hands.key_down("w", Map::new());
        hands.key_down("shift", Map::new());
        hands.key_up("shift");
        drop(turn);
        let turn = hands.begin("eve");
        hands.key_down("a", Map::new());
        drop(turn);
        let _turn = hands.begin("ada");
        let names: Vec<String> = hands.take_keys().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["w"]);
        assert_eq!(let_go_told(&names), "The key w was held down and was let go.");
    }
}
