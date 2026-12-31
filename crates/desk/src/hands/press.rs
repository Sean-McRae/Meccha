//! What a step presses, as the program itself names it: whether that sends,
//! buys, deletes or gives access is told from the words on the control. It is
//! looked up when the person is asked, and again right before it happens
//! ([`Watch::press`]): in between it may have become another.

use super::*;

/// What a step presses.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Press {
    pub program: String,
    /// The title of its window and, of a small one, the words in it: what an
    /// "OK" agrees to.
    pub title: String,
    pub says: String,
    /// How the call points at it: an index, words, a place.
    pub at: String,
    /// The words on the control, the first is its name, and on what else can
    /// be pressed at the same place.
    pub names: Vec<String>,
    /// Enter in the field called so, "" where none is known.
    pub field: Option<String>,
    /// The controls that Enter may press: role and name.
    pub after: Vec<(String, String)>,
    /// Keys that send, or that delete what is chosen, whatever the names say.
    pub sends: bool,
    pub deletes: bool,
    /// What the call itself says that this does.
    pub does: String,
    /// The program names nothing there.
    pub unnamed: bool,
    /// Only the call's own words: the control is not there yet.
    pub guess: bool,
    /// The step of a batch it belongs to, the first is 0.
    pub step: usize,
    /// The call does nothing before it.
    pub first: bool,
    /// The call does nothing but write and press.
    pub alone: bool,
    /// What stands before it in the window, the nearest first: role and name.
    /// Like `fields` only of a press that counts (see [`judged_by`]).
    pub near: Vec<(String, String)>,
    /// What the window's fields hold, by their names; no secrets.
    pub fields: Vec<(String, String)>,
    /// What stands in such a field as a piece of its own: the recipients in
    /// many a mail program, each as `"Name" <address>`.
    pub pieces: Vec<(String, String)>,
    /// The control itself.
    pub node: String,
    /// The row it stands in, where others in the window are called the same.
    pub row: String,
}

/// What a field holds, as it is sent: with its lines, and one character more
/// than is ever shown whole, so that who shows it knows that it goes on.
fn whole(text: &str) -> String {
    text.trim().replace("\r\n", "\n").replace('\r', "\n").chars().take(100_001).collect()
}

/// Whether a press does something that is asked about.
static COUNTS: std::sync::OnceLock<fn(&Press) -> bool> = std::sync::OnceLock::new();

/// Says of which presses it is worth knowing what they send, and to whom.
/// Without it, of all.
pub fn judged_by(counts: fn(&Press) -> bool) {
    let _ = COUNTS.set(counts);
}

/// What is pressed, before its name is known.
#[derive(Clone, Copy)]
pub(super) enum At<'a> {
    Line(&'a Line),
    Point(i32, i32),
    /// A combination, and the control it goes to where that is known.
    Keys(&'a [String], Option<&'a str>),
    Words(&'a str),
}

/// A window as it is right now, without giving its controls indexes.
pub(super) struct Seen {
    pub(super) view: View,
    nodes: Vec<Node>,
}

/// A press there writes, chooses or marks, and does nothing else.
const QUIET: &[&str] = &["text box", "password box", "combo box", "slider", "spinner", "calendar", "column header", "document"];
/// Pressing one of these is taking it.
const TAKEN: &[&str] = &["row", "list item", "tree item"];
/// With Ctrl or Cmd these mark, copy, find or move, wherever one is.
const HARMLESS: &[&str] = &["a", "c", "x", "v", "z", "y", "f", "b", "i", "u", "tab", "home", "end", "left", "right", "up", "down", "pageup", "pagedown", "insert"];

/// `Edit > Delete`: the entry itself.
fn entry(name: &str) -> String {
    name.rsplit(" > ").next().unwrap_or(name).to_string()
}

fn words_on(l: &Line) -> Vec<String> {
    let mut all: Vec<String> = std::iter::once(&l.name).chain(&l.also).map(|n| entry(n)).filter(|n| !n.trim().is_empty()).collect();
    // A row's cells tell what it holds, not what it does.
    if TAKEN.contains(&l.role.as_str()) {
        all.truncate(1);
    }
    all
}

/// The words in a window that holds little else: a question.
fn question(view: &View) -> String {
    if view.lines.iter().filter(|l| l.index.is_some()).count() > 8 {
        return String::new();
    }
    let said: Vec<&str> = view.lines.iter().filter(|l| l.index.is_none()).map(|l| l.text.as_str()).collect();
    cap(&said.join(" "), 400)
}

/// Whether these keys may press something, so that it is worth a look.
fn may_press(combo: &[String], w: &Window) -> bool {
    let Some((last, with)) = combo.split_last() else { return false };
    let held = |k: &str| with.iter().any(|w| w == k);
    match last.as_str() {
        "enter" | "space" | "delete" => true,
        "backspace" => held("win"),
        k if keys::is_modifier(k) => false,
        k if with.is_empty() => k.chars().count() == 1 && asks(w),
        k => held("alt") || (held("ctrl") || held("rightctrl") || held("win")) && !HARMLESS.contains(&k),
    }
}

/// The key among what is typed that may press something: Enter, or the one
/// letter that answers a question.
pub(super) fn typed(text: &str) -> Option<Vec<String>> {
    if text.contains('\n') {
        return Some(vec!["enter".into()]);
    }
    (text.chars().count() == 1).then(|| keys::key(text).ok()).flatten().map(|k| vec![k])
}

/// A window as small as a question, where a letter alone may answer.
fn asks(w: &Window) -> bool {
    w.rect.w <= 700 && w.rect.h <= 450
}

/// `<Alt>s`, `Alt+S`: the keys a control says it goes by.
fn goes_by(node: &Node, combo: &[String]) -> bool {
    let said = node.keys.replace('<', "").replace('>', "+");
    !said.trim().is_empty() && keys::sequence(&said).is_ok_and(|all| matches!(all.as_slice(), [one] if one == combo))
}

/// Whether a step presses the left mouse button.
fn left(step: &Value) -> bool {
    let raw = step.get("action").and_then(Value::as_str).unwrap_or("");
    matches!(action(step).as_str(), "click" | "double") && raw != "middle_click" && word(step, "button").is_none_or(|b| b.eq_ignore_ascii_case("left"))
}

/// Who a piece of a field is, as it can be read again: `"Name" <address>`.
/// Often only its help text has the address.
fn piece(n: &Node) -> Option<String> {
    let name = squash(&n.name);
    let address = |text: &str| text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '(' | ')' | ',' | ';' | '"')).find(|w| w.trim_matches('@').contains('@')).map(str::to_string);
    let known = address(&name).or_else(|| address(&n.help));
    let kind = n.role == "list item" || known.is_some() && matches!(n.role.as_str(), "button" | "link" | "text" | "group" | "custom");
    if name.is_empty() || !kind {
        return None;
    }
    let Some(address) = known else { return Some(format!("\"{}\"", name.replace('"', "'"))) };
    let called = name.split('<').next().unwrap_or("").replace(&address, "").replace('"', "'");
    let called = called.trim_matches(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '\''));
    Some(if called.is_empty() { address } else { format!("\"{called}\" <{address}>") })
}

/// The pieces that stand in the fields of a window: within a field, before it
/// in the same place, on its line or on those above it, or behind it.
fn pieces(nodes: &[Node]) -> Vec<(String, String)> {
    let is_field = |n: &Node| !n.secret && !n.fixed && matches!(n.role.as_str(), "text box" | "combo box" | "document");
    let below = |i: usize| nodes[i + 1..].iter().position(|n| n.depth <= nodes[i].depth).map_or(nodes.len(), |k| i + 1 + k);
    let mut out = Vec::new();
    for (i, f) in nodes.iter().enumerate().filter(|(_, n)| is_field(n) && !n.name.trim().is_empty()) {
        // The place that holds more than the field and its label.
        let up = |i: usize| nodes[..i].iter().rposition(|n| n.depth < nodes[i].depth);
        let mut around = up(i);
        while let Some(p) = around.filter(|p| !(p + 1..below(*p)).any(|k| k != i && !(i..below(i)).contains(&k) && (is_field(&nodes[k]) || piece(&nodes[k]).is_some()))) {
            around = up(p);
        }
        let Some(p) = around else { continue };
        let name = squash(&f.name);
        let mut add = |all: &[Node], fits: &mut dyn FnMut(&Node) -> bool| {
            let mut within = None;
            for n in all {
                if within.is_some_and(|d| n.depth > d) {
                    continue;
                }
                within = None;
                if let Some(who) = piece(n) {
                    // What stands in a piece, as its cross, is none.
                    within = Some(n.depth);
                    if fits(n) {
                        out.push((name.clone(), who));
                    }
                }
            }
        };
        let end = below(i);
        // What a list offers is not what was chosen.
        if f.role != "combo box" {
            add(&nodes[i + 1..end], &mut |_| true);
        }
        let from = nodes[p + 1..i].iter().rposition(is_field).map_or(p + 1, |k| below(p + 1 + k).min(i));
        let mut top = f.rect.y;
        for n in nodes[from..i].iter().rev().filter(|n| piece(n).is_some() && !n.rect.empty()) {
            if n.rect.y + n.rect.h + f.rect.h >= top && n.rect.y < f.rect.y + f.rect.h {
                top = top.min(n.rect.y);
            }
        }
        add(&nodes[from..i], &mut |n| n.rect.empty() || n.rect.y >= top && n.rect.y < f.rect.y + f.rect.h);
        let to = nodes[end..below(p)].iter().position(is_field).map_or(below(p), |k| end + k);
        add(&nodes[end..to], &mut |n| !n.rect.empty() && n.rect.y < f.rect.y + f.rect.h && f.rect.y < n.rect.y + n.rect.h);
    }
    out
}

impl Hands {
    fn seen(&mut self, w: &Window) -> Result<Seen> {
        let tree = self.read(w)?;
        Ok(Seen { view: View::of(w.id, &tree, &mut |_| 0), nodes: tree.nodes })
    }

    fn seen_in<'k>(&mut self, w: &Window, known: &'k mut Option<Seen>) -> Result<&'k Seen> {
        if known.as_ref().is_none_or(|s| s.view.window != w.id) {
            *known = Some(self.seen(w)?);
        }
        known.as_ref().ok_or_else(|| "nothing was read".into())
    }

    /// What that presses in this window as it is now; none where nothing is
    /// pressed. `known`: a look at a window that is fresh enough.
    fn press_of(&mut self, session: &str, w: &Window, at: At, known: &mut Option<Seen>) -> Result<Option<Press>> {
        let mut out = Press { program: if w.shell { DESKTOP.into() } else { w.program.clone() }, title: w.title.clone(), ..Press::default() };
        match at {
            At::Words(said) => (out.names, out.guess) = (vec![entry(said)], true),
            At::Line(line) => {
                if QUIET.contains(&line.role.as_str()) {
                    return Ok(None);
                }
                let now = self.desk.node(&line.node)?.map(|n| (squash(&n.name), squash(&n.help))).unwrap_or_default();
                out.node = line.node.clone();
                out.row = line.with.first().filter(|_| line.alike).cloned().unwrap_or_default();
                out.names = match now {
                    // It has no name of its own: the words in it.
                    (name, _) if name.is_empty() => self.seen_in(w, known)?.view.lines.iter().find(|l| l.node == line.node).map_or_else(|| words_on(line), words_on),
                    (name, _) if entry(&line.name) == name || line.name == name => words_on(line),
                    (name, help) => [name, help].into_iter().filter(|n| !n.is_empty()).collect(),
                };
                let had = self.session(session).view.as_ref().filter(|v| v.window == w.id).map(question);
                out.says = match had {
                    Some(says) => says,
                    None => question(&self.seen_in(w, known)?.view),
                };
                out.unnamed = out.names.is_empty();
            }
            At::Point(x, y) => {
                if w.id == 0 {
                    return Ok(None);
                }
                let seen = self.seen_in(w, known)?;
                let mut here: Vec<&Line> = seen.view.lines.iter().rev().filter(|l| l.rect.holds(x, y)).collect();
                here.sort_by_key(|l| l.rect.area());
                let (works, texts): (Vec<&Line>, Vec<&Line>) = here.into_iter().partition(|l| l.index.is_some());
                let said = || texts.iter().find(|l| !l.name.is_empty() && matches!(l.role.as_str(), "text" | "label" | "paragraph" | "heading" | "image" | "static")).map(|l| vec![l.name.clone()]).unwrap_or_default();
                out.says = question(&seen.view);
                match works.first() {
                    Some(top) if QUIET.contains(&top.role.as_str()) => {
                        // A page is more than a field, unless it is written in.
                        if top.role != "document" || seen.nodes.iter().any(|n| n.id == top.node && !n.fixed && n.can(Can::Set)) {
                            return Ok(None);
                        }
                        out.names = said();
                    }
                    Some(top) => {
                        out.node = top.node.clone();
                        out.row = top.with.first().filter(|_| top.alike).cloned().unwrap_or_default();
                        out.names = words_on(top);
                        let more = works[1..].iter().filter(|l| !QUIET.contains(&l.role.as_str()) && !TAKEN.contains(&l.role.as_str()));
                        out.names.extend(more.flat_map(|l| words_on(l)));
                    }
                    None => out.names = said(),
                }
                out.unnamed = out.names.is_empty();
            }
            At::Keys(combo, field) => {
                // What is typed into a terminal is judged as a command.
                if w.id == 0 || !may_press(combo, w) {
                    return Ok(None);
                }
                let wrote = self.wrote.clone().filter(|(at, _)| *at == w.id).map(|(_, id)| id);
                let seen = self.seen_in(w, known)?;
                let lines = &seen.view.lines;
                let focused = || seen.nodes.iter().rev().find(|n| n.focused && n.role != "window").map(|n| n.id.clone());
                let id = field.map(str::to_string).or_else(focused).or(wrote);
                let place = id.and_then(|id| lines.iter().position(|l| l.node == id));
                let on = place.map(|i| &lines[i]);
                // But some programs of a shell are windows with fields.
                if guard::runs_commands(w) && on.is_none_or(|l| l.role != "text box") {
                    return Ok(None);
                }
                let writes = on.is_some_and(|l| matches!(l.role.as_str(), "text box" | "password box" | "combo box" | "document" | "spinner"));
                let from = |i: usize| -> Vec<(String, String)> { lines[i..].iter().filter(|l| l.index.is_some() && !l.field).map(|l| (l.role.clone(), words_on(l).into_iter().next().unwrap_or_default())).collect() };
                let (last, with) = combo.split_last().unwrap();
                let held = |k: &str| with.iter().any(|w| w == k);
                let plain = with.iter().all(|k| k.contains("shift"));
                let command = held("ctrl") || held("rightctrl") || held("win");
                out.says = question(&seen.view);
                if let Some(n) = seen.nodes.iter().find(|n| !n.disabled && (goes_by(n, combo) || !writes && with.is_empty() && goes_by(n, &["alt".to_string(), last.clone()]))) {
                    out.names = vec![entry(&squash(&n.name))];
                } else if last == "enter" && plain {
                    match on {
                        Some(l) if TAKEN.contains(&l.role.as_str()) && !w.popup => return Ok(None),
                        Some(l) if !l.field => out.names = words_on(l),
                        _ => (out.field, out.after) = (Some(on.map(|l| l.name.clone()).unwrap_or_default()), from(place.map_or(0, |i| i + 1))),
                    }
                } else if last == "space" && plain {
                    match on.filter(|l| !QUIET.contains(&l.role.as_str()) && !TAKEN.contains(&l.role.as_str())) {
                        Some(l) => out.names = words_on(l),
                        None => return Ok(None),
                    }
                } else if last == "enter" && command {
                    (out.sends, out.after) = (true, from(0));
                } else if !writes && (last == "delete" && !with.is_empty() && plain || (last == "delete" || last == "backspace" && held("win")) && !held("alt") && (w.shell || guard::holds_files(w))) {
                    out.deletes = true;
                } else {
                    return Ok(None);
                }
                out.node = on.map(|l| l.node.clone()).unwrap_or_default();
            }
        }
        if w.id != 0 && COUNTS.get().is_none_or(|counts| counts(&out)) {
            self.around(w, known, &mut out)?;
        }
        Ok(Some(out))
    }

    /// What it sends, and to whom, stands in the fields around it.
    fn around(&mut self, w: &Window, known: &mut Option<Seen>, out: &mut Press) -> Result<()> {
        let seen = self.seen_in(w, known)?;
        let lines = &seen.view.lines;
        // Of a key: from the field it goes to, that one too.
        let end = lines.iter().position(|l| l.node == out.node).map_or(lines.len(), |i| if out.field.is_some() { i + 1 } else { i });
        out.near = lines[..end].iter().rev().filter(|l| l.index.is_some()).take(12).map(|l| (l.role.clone(), l.name.clone())).collect();
        let holds = |n: &&Node| !n.secret && !n.fixed && matches!(n.role.as_str(), "text box" | "combo box" | "document") && n.value.as_deref().is_some_and(|v| !v.trim().is_empty());
        // Whole: somebody at the end of a long list gets it too.
        out.fields = seen.nodes.iter().filter(holds).map(|n| (squash(&n.name), whole(n.value.as_deref().unwrap_or("")))).collect();
        out.pieces = pieces(&seen.nodes);
        Ok(())
    }

    /// Right before something is pressed: whether it still is what was
    /// allowed. If not, nothing is done, and the model sees how it is now.
    pub(super) fn pressing(&mut self, run: &mut Run, w: &Window, step: &Value, at: At, first: bool) -> Result<()> {
        self.pressing_seen(run, w, step, at, first, None)
    }

    /// The control at a place of a window, and the look that told it.
    pub(super) fn lies_at(&mut self, session: &str, w: &Window, x: i32, y: i32) -> (Option<Line>, Option<Seen>) {
        let Some(seen) = (w.id != 0).then(|| self.seen(w).ok()).flatten() else { return (None, None) };
        let numbers = &self.session(session).numbers;
        let line = seen.view.lines.iter().rev().filter(|l| l.index.is_some() && l.rect.holds(x, y)).min_by_key(|l| l.rect.area()).map(|l| Line { index: numbers.get(&l.node).copied(), ..l.clone() });
        (line, Some(seen))
    }

    /// The same after a look that was just taken.
    pub(super) fn pressing_seen(&mut self, run: &mut Run, w: &Window, step: &Value, at: At, first: bool, mut known: Option<Seen>) -> Result<()> {
        let session = run.ask.session.clone();
        let does = word(step, "does").unwrap_or_default();
        let found = self.press_of(&session, w, at, &mut known)?;
        if let At::Keys(combo, Some(field)) = at {
            if combo.last().is_some_and(|k| k == "enter") {
                self.lands(run, w, field, &mut known)?;
            }
        }
        if found.is_none() && does.is_empty() {
            return Ok(());
        }
        let program = if w.shell { DESKTOP.to_string() } else { w.program.clone() };
        let press = Press { does, first: first && run.first, ..found.unwrap_or_else(|| Press { program: program.clone(), title: w.title.clone(), ..Press::default() }) };
        if let Err(why) = run.watch.press(&press) {
            run.surprised = true;
            return Err(why);
        }
        if press.unnamed && press.does.is_empty() && self.session(&session).unnamed.insert(program.clone()) {
            run.notes.push(format!("{program} names no control at that place. Where a press there sends, buys, deletes, publishes or gives access, say so in the call, for example \"does\":\"sends the message\""));
        }
        Ok(())
    }

    /// Enter in a field presses, in many programs, the button that has the
    /// keyboard in their window: that must not be another than was meant.
    fn lands(&mut self, run: &mut Run, w: &Window, field: &str, known: &mut Option<Seen>) -> Result<()> {
        for again in [false, true] {
            if again {
                self.pause(run, 60)?;
                *known = None;
            }
            let seen = self.seen_in(w, known)?;
            let has = |id: &str| seen.nodes.iter().any(|n| n.id == id && n.focused);
            let other = seen.view.lines.iter().find(|l| l.index.is_some() && l.node != field && !l.field && !QUIET.contains(&l.role.as_str()) && has(&l.node));
            let Some(other) = other.filter(|_| !has(field)) else { return Ok(()) };
            if again {
                return Err(if run.shared { format!("the keyboard is on {} \"{}\" there and not in the field, so Enter was not pressed. Click the button that is meant", other.role, other.name) } else { SHARED.into() });
            }
        }
        Ok(())
    }

    /// What a call presses, as far as that is known before it begins.
    pub fn presses(&mut self, session: &str, input: &Value) -> Vec<Press> {
        self.catch_up(session);
        let steps = if action(input) == "batch" { steps_of(input) } else { vec![input.clone()] };
        let (mut out, mut known) = (Vec::new(), None);
        // In a program that the call itself opens nothing is known yet.
        let (mut first, mut opened, mut alone) = (true, false, true);
        // What the call writes before it presses.
        let mut wrote: Vec<(String, String, bool)> = Vec::new();
        for (number, step) in steps.iter().enumerate().filter(|(_, s)| !only_looks(s)) {
            let had = out.len();
            self.writes_of(session, step, opened, &mut wrote);
            self.presses_of(session, step, opened, &mut known, &mut out);
            alone &= out.len() > had || matches!(action(step).as_str(), "type" | "set");
            let does = word(step, "does").unwrap_or_default();
            if out.len() == had && !does.is_empty() {
                out.push(Press { program: self.program_of(session, step).unwrap_or_default(), ..Press::default() });
            }
            for (i, p) in out[had..].iter_mut().enumerate() {
                (p.does, p.first, p.step) = (does.clone(), first && i == 0, number);
                for (name, text, over) in &wrote {
                    match p.fields.iter_mut().find(|(n, _)| n == name) {
                        Some((_, had)) if *over => *had = text.clone(),
                        Some((_, had)) => had.push_str(text),
                        None => p.fields.push((name.clone(), text.clone())),
                    }
                }
            }
            (first, opened) = (false, opened || action(step) == "open");
        }
        out.iter_mut().for_each(|p| p.alone = alone);
        out
    }

    /// What a step writes, and into which field; whether over what it holds.
    fn writes_of(&mut self, session: &str, step: &Value, opened: bool, out: &mut Vec<(String, String, bool)>) {
        let act = action(step);
        let all: Vec<(Value, Value)> = match (act.as_str(), step.get("fields").and_then(Value::as_object)) {
            ("set", Some(fields)) => fields.iter().map(|(k, v)| (json!(k), v.clone())).collect(),
            ("set" | "type", _) => target_of(step).or_else(|| step.get("into")).cloned().zip(get(step, &["value", "text", "option", "to"]).cloned()).into_iter().collect(),
            _ => return,
        };
        let over = act == "set" || yes(step, "clear") || yes(step, "replace");
        for (target, value) in all {
            let Some((_, line)) = self.there(session, step, &target, Want::Field, opened) else { continue };
            if matches!(line.role.as_str(), "text box" | "combo box" | "document") {
                let text = whole(&text_of(&value));
                match out.iter_mut().find(|(name, ..)| *name == line.name) {
                    Some(had) if over => *had = (line.name, text, true),
                    Some(had) => had.1.push_str(&text),
                    None => out.push((line.name, text, over)),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, session: &str, w: &Window, at: At, said: String, known: &mut Option<Seen>, out: &mut Vec<Press>) {
        if let Ok(Some(p)) = self.press_of(session, w, at, known) {
            out.push(Press { at: said, ..p });
        }
    }

    fn presses_of(&mut self, session: &str, step: &Value, opened: bool, known: &mut Option<Seen>, out: &mut Vec<Press>) {
        let act = action(step);
        let keys = match act.as_str() {
            "key" => keys_of(step).unwrap_or_default(),
            "hold" if get(step, &["keys", "key"]).is_some() => keys_of(step).map(|k| vec![k.concat()]).unwrap_or_default(),
            "type" if yes(step, "enter") || yes(step, "submit") => vec![vec!["enter".to_string()]],
            "type" => get(step, &["text", "value"]).and_then(|t| typed(&text_of(t))).into_iter().collect(),
            _ => Vec::new(),
        };
        let steps = if act == "hold" { steps_of(step) } else { Vec::new() };
        if act == "set" {
            let one = step.get("fields").and_then(Value::as_object).map(|f| f.iter().map(|(k, v)| (json!(k), v.clone())).collect::<Vec<_>>());
            let all = one.unwrap_or_else(|| target_of(step).cloned().zip(get(step, &["value", "text", "option", "checked", "to"]).cloned()).into_iter().collect());
            for (target, value) in all {
                let Some((w, line)) = self.there(session, step, &target, Want::Field, opened) else { continue };
                let (at, text) = (text_of(&target), text_of(&value));
                match line.role.as_str() {
                    "combo box" => self.add(session, &w, At::Words(&text), at, known, out),
                    _ if text.contains('\n') => self.add(session, &w, At::Keys(&["enter".to_string()], Some(&line.node)), at, known, out),
                    _ => self.add(session, &w, At::Line(&line), at, known, out),
                }
            }
            return;
        }
        if keys.is_empty() && !(left(step) || act == "hold" && word(step, "button").is_none_or(|b| b != "right")) {
            return;
        }
        // Where: by its index or words, by place, or the window itself.
        let want = if act == "type" { Want::Field } else { Want::Any };
        let target = target_of(step).or_else(|| step.get("into")).filter(|v| !v.is_array() && !v.is_object()).cloned();
        let spot = match &target {
            Some(t) => self.there(session, step, t, want, opened).map(|(window, line)| Place { window, line: Some(line), point: None }),
            None if opened && get(step, &["window"]).is_none() => None,
            None => self.point_of(session, step, (&["target", "index", "element", "on"], "x", "y")).ok().flatten(),
        };
        let window = match (&spot, get(step, &["window"])) {
            (Some(p), _) => Some(p.window.clone()),
            (None, Some(w)) => self.named(session, w).ok(),
            (None, None) if opened => None,
            (None, None) => self.current(session).ok(),
        };
        let line = spot.as_ref().and_then(|p| p.line.as_ref());
        let at = target.as_ref().map(text_of).or_else(|| Some(format!("{}, {}", num(step, "x")?, num(step, "y")?))).unwrap_or_default();
        if !keys.is_empty() {
            for combo in keys.iter().filter(|k| !global(std::slice::from_ref(*k))) {
                if let Some(w) = &window {
                    self.add(session, w, At::Keys(combo, line.map(|l| l.node.as_str())), keys::said(combo), known, out);
                }
            }
        } else if let Some(l) = line {
            self.add(session, &spot.as_ref().unwrap().window, At::Line(l), at, known, out);
        } else if let Some((w, (x, y))) = spot.as_ref().and_then(|p| Some((&p.window, p.point?))) {
            self.add(session, w, At::Point(x, y), at, known, out);
        } else if let Some(t) = target.as_ref().filter(|t| as_index(t).is_none()) {
            self.add(session, &window.unwrap_or_default(), At::Words(&text_of(t)), at, known, out);
        }
        for s in &steps {
            self.presses_of(session, s, opened, known, out);
        }
    }

    /// The control a step means, if it is there now: nothing is waited for or
    /// scrolled to.
    fn there(&mut self, session: &str, step: &Value, v: &Value, want: Want, opened: bool) -> Option<(Window, Line)> {
        if let Some(i) = as_index(v) {
            let s = self.session(session);
            let (window, line) = s.meant.get(&i).or(s.seen.get(&i)).cloned()?;
            let w = self.windows(session).ok()?.into_iter().find(|w| w.id == window)?;
            if self.stands(&line).ok().flatten().is_some() {
                return Some((w, line));
            }
            let now = same::resolve(&line, &self.seen(&w).ok()?.view).map(|l| Line { index: line.index, ..l });
            return Some((w, now.unwrap_or(line)));
        }
        let q = squash(v.as_str()?);
        let w = match get(step, &["window"]) {
            Some(name) => self.named(session, name).ok()?,
            None if opened => return None,
            None => self.current(session).ok()?,
        };
        if let Some(view) = self.session(session).view.clone().filter(|v| v.window == w.id) {
            if let Picked::One(l) = view.pick(&q, want) {
                if self.desk.node(&l.node).ok().flatten().is_some_and(|n| squash(&n.name) == l.name || l.name.is_empty()) {
                    return Some((w, l.clone()));
                }
            }
        }
        match self.seen(&w).ok()?.view.pick(&q, want) {
            Picked::One(l) => Some((w, l.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipients_beside_a_field_are_read_with_it() {
        let n = |depth: usize, role: &str, name: &str, x: i32, y: i32| Node { id: format!("{role}{x}.{y}"), depth, role: role.into(), name: name.into(), rect: Rect::new(x, y, 80, 20), ..Node::default() };
        let tall = |n: Node| Node { rect: Rect { h: 400, ..n.rect }, ..n };
        let nodes = [
            n(0, "window", "Letter", 0, 0),
            tall(n(1, "list", "Folders", 0, 40)),
            n(2, "list item", "Inbox", 0, 40),
            n(2, "list item", "Drafts", 0, 60),
            n(1, "group", "", 100, 40),
            // Two lines of them, and the field after the last.
            n(2, "list", "", 100, 40),
            n(3, "list item", "Smith, Anna <anna@x.example>", 100, 40),
            n(4, "button", "Remove anna@x.example", 170, 40),
            Node { help: "bob@x.example".into(), ..n(3, "list item", "Bob", 100, 60) },
            n(2, "pane", "", 200, 60),
            n(3, "text box", "To", 200, 60),
            n(1, "group", "", 100, 90),
            n(2, "text box", "Cc", 100, 90),
            n(2, "button", "eve@x.example", 200, 90),
            // What it offers for what is typed.
            n(2, "list item", "Carl", 100, 120),
            n(1, "text box", "Subject", 100, 150),
        ];
        let all = pieces(&nodes);
        let of = |name: &str| all.iter().filter(|p| p.0 == name).map(|p| p.1.as_str()).collect::<Vec<_>>();
        assert_eq!(of("To"), ["\"Smith, Anna\" <anna@x.example>", "\"Bob\" <bob@x.example>"]);
        assert_eq!(of("Cc"), ["eve@x.example"]);
    }
}
