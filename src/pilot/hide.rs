//! What of a call may be shown to people: the texts it types into fields the
//! page itself marks as secret become dots. Told from the last view of the
//! page, or by asking the page; what cannot be told stays readable, so the
//! user can judge what they approve.

use super::aim::{as_index, Picked, Want};
use super::steps::{as_text, fields_of};
use super::{page, Drive, Pilot};
use crate::browser::control::Daemon;
use crate::browser::input::secret::{self, DOTS};
use crate::browser::{DaemonState, IndexSource};
use crate::tools::browser::{parse_call, Call};
use serde_json::{json, Value};
use std::sync::Mutex;

/// The steps a call comes to, in order: itself, or those it has. One
/// that cannot be read here (the engine may still make sense of it) stays
/// the `batch` or `act` it is.
pub fn steps_of(call: &Call) -> Vec<Call> {
    fn into(call: &Call, out: &mut Vec<Call>) {
        let inner: Option<Vec<Call>> = match call.action.as_str() {
            "batch" | "play" => call.params.get("steps").and_then(Value::as_array).and_then(|s| s.iter().map(|s| parse_call(s).ok()).collect()),
            "act" => {
                let params = call.params.get("params").cloned().unwrap_or_else(|| json!({}));
                call.params.get("action").and_then(|a| parse_call(&json!({"action": a, "params": params})).ok()).map(|c| vec![c])
            }
            _ => None,
        };
        match inner {
            Some(steps) => steps.iter().for_each(|s| into(s, out)),
            None => out.push(call.clone()),
        }
    }
    let mut out = Vec::new();
    into(call, &mut out);
    out
}

/// What the page calls the elements a call names, by the index or the words
/// it names them with; told from the last view of the tab.
pub fn names(state: &DaemonState, tab: &str, call: &Call) -> serde_json::Map<String, Value> {
    let t = state.ext::<Pilot>().tabs.lock().unwrap().get(tab).cloned().unwrap_or_default();
    let mut out = serde_json::Map::new();
    for c in steps_of(call) {
        for v in ["target", "index", "index1", "index2", "from", "to", "submit"].iter().filter_map(|k| c.params.get(*k)) {
            let index = as_index(v).or_else(|| match t.latest.as_ref()?.pick(v.as_str()?, Want::Any) {
                Picked::One(i) => Some(i),
                _ => None,
            });
            let Some(l) = index.and_then(|i| t.seen.get(&i)) else { continue };
            let said = if l.name.trim().is_empty() { &l.role } else { &l.name };
            if !said.is_empty() {
                out.insert(as_text(v), json!(said));
            }
        }
    }
    out
}

/// What a call does on its page that leaves it (`permissions::acts`), told
/// by the names on the last view of the tab, or by the call's own words.
pub fn acts(at: Option<(&DaemonState, String)>, call: &Call) -> Vec<&'static str> {
    let mut t = super::Tab::default();
    let mut asked = String::new();
    if let Some((state, tab)) = at {
        let open = state.instance().and_then(|inst| crate::browser::input::dialogs::pending_on(state, &inst, &tab));
        asked = open.and_then(|d| Some(d.get("message")?.as_str()?.to_string())).unwrap_or_default();
        if let Some(known) = state.ext::<Pilot>().tabs.lock().unwrap().get(&tab) {
            t = known.clone();
        }
    }
    acts_on(t.latest.as_deref(), &t.seen, call, &asked)
}

fn acts_on(view: Option<&page::View>, seen: &std::collections::BTreeMap<u64, page::Line>, call: &Call, asked: &str) -> Vec<&'static str> {
    use crate::permissions::acts::{agreed, entered, has_enter, pressed, POSTS};
    let title = view.map_or("", |v| v.title.as_str());
    let line = |v: &Value| {
        let index = as_index(v).or_else(|| match view?.pick(v.as_str()?, Want::Any) {
            Picked::One(i) => Some(i),
            _ => None,
        })?;
        seen.get(&index)
    };
    let press = |v: &Value| match line(v) {
        Some(l) if l.is_field() => None,
        Some(l) => pressed(&l.name, title),
        None => pressed(v.as_str()?, title),
    };
    let enter = |field: Option<u64>| {
        let lines = &view?.lines;
        let at = lines.iter().position(|l| if field.is_some() { l.index == field } else { l.focused })?;
        let controls = lines[at + 1..].iter().filter(|l| l.index.is_some() && !l.is_field());
        entered(&lines[at].name, controls.map(|l| (l.role.as_str(), l.name.as_str())), title)
    };
    let mut out = Vec::new();
    // The field the keyboard is in, once a step says so.
    let mut field = None;
    for c in steps_of(call) {
        let p = |k: &str| c.params.get(k);
        let at = p("target").or_else(|| p("index"));
        let text = |k: &str| p(k).and_then(Value::as_str).unwrap_or("");
        let effect = match c.action.as_str() {
            "click" | "mouse_click" | "touch_tap" => {
                field = at.and_then(line).filter(|l| l.is_field()).and_then(|l| l.index);
                at.and_then(press)
            }
            "input" => {
                field = at.and_then(line).and_then(|l| l.index).or(field);
                text("text").ends_with('\n').then(|| enter(field)).flatten()
            }
            "fill" => {
                field = fields_of(&c).last().and_then(|(target, _)| line(target)).and_then(|l| l.index).or(field);
                match p("submit") {
                    Some(Value::Bool(true)) => enter(field),
                    Some(v) if !v.is_null() && v != false => press(v),
                    _ => None,
                }
            }
            // OK to what the page asks.
            "resolve_dialog" if p("accept").is_none_or(super::on) => agreed(asked),
            "send_keys" if has_enter(text("keys")) => enter(field),
            "key_press" if has_enter(text("key")) => enter(field),
            "fetch" if !matches!(text("method").to_ascii_uppercase().as_str(), "" | "GET" | "HEAD" | "OPTIONS") => Some(POSTS),
            _ => None,
        };
        if let Some(effect) = effect.filter(|e| !out.contains(e)) {
            out.push(effect);
        }
    }
    out
}

/// Whether anything in the call is typed.
pub fn types(call: &Call) -> bool {
    steps_of(call).iter().any(|c| matches!(c.action.as_str(), "input" | "fill") || secret::keyed_text(&c.action, &c.params).is_some())
}

/// The secrets among what `call` types. `live`: the page may be asked.
pub async fn secrets(daemon: &Daemon, who: &str, tab: &str, call: &Call, live: bool) -> Vec<String> {
    let Some(inst) = daemon.state.instance() else { return Vec::new() };
    let d = Drive { daemon, who, state: &daemon.state, inst, pilot: daemon.state.ext::<Pilot>(), found: Mutex::default(), chooser: Mutex::default() };
    let mut out = Vec::new();
    // Whether the keyboard goes to a secret field, once a step says so.
    // Before that the page knows; after one that moves it nobody does.
    let mut focus = None;
    for c in steps_of(call) {
        let at = c.params.get("target").or_else(|| c.params.get("index")).cloned();
        if c.action == "fill" {
            for (target, value) in fields_of(&c) {
                let hides = d.hides(tab, &target, Want::Field, live).await;
                if hides {
                    out.push(as_text(&value));
                }
                focus = Some(hides);
            }
        } else if c.action == "input" {
            let hides = match (&at, c.params.get("frame_id"), c.params.get("selector")) {
                (Some(t), _, _) => d.hides(tab, t, Want::Field, live).await,
                (None, Some(f), Some(s)) => live && secret::named(d.state, &d.inst, f, s).await,
                // Where the keyboard is.
                _ => match focus {
                    Some(known) => known,
                    None => live && secret::focused(d.state, &d.inst).await,
                },
            };
            if hides {
                out.push(c.params.get("text").map(as_text).unwrap_or_default());
            }
            focus = Some(hides);
        } else if let Some(text) = secret::keyed_text(&c.action, &c.params) {
            let hides = match focus {
                Some(known) => known,
                None => live && secret::focused(d.state, &d.inst).await,
            };
            if hides {
                out.push(text.to_string());
            }
        } else if let (Some(t), true) = (&at, matches!(c.action.as_str(), "click" | "mouse_click")) {
            focus = Some(d.hides(tab, t, Want::Any, live).await);
        } else if !crate::tools::browser::looks_only(&c) {
            focus = Some(false);
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// The call with every one of `secrets` as dots, wherever it stands.
pub fn masked(input: &Value, secrets: &[String]) -> Value {
    fn walk(v: &mut Value, secrets: &[String]) {
        match v {
            Value::String(_) | Value::Number(_) if secrets.contains(&as_text(v)) => *v = json!(DOTS),
            // Params written as text.
            Value::String(s) if s.trim_start().starts_with('{') && secrets.iter().any(|x| s.contains(x.as_str())) => {
                if let Ok(mut inner) = serde_json::from_str::<Value>(s) {
                    walk(&mut inner, secrets);
                    *v = inner;
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, secrets)),
            Value::Object(o) => o.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "action" | "index" | "timeout")).for_each(|(_, v)| walk(v, secrets)),
            _ => {}
        }
    }
    let mut out = input.clone();
    if !secrets.is_empty() {
        walk(&mut out, secrets);
    }
    out
}

impl Drive<'_> {
    /// Whether what `at` names (an index or a description) is a secret field
    /// of this tab.
    async fn hides(&self, tab: &str, at: &Value, want: Want, live: bool) -> bool {
        let t = self.tab(tab);
        let known = |i: u64| t.seen.get(&i).is_some_and(|l| l.secret);
        if let Some(i) = as_index(at) {
            if known(i) {
                return true;
            }
            if !live {
                return false;
            }
            if let Ok(n) = self.dom().engine_node(i) {
                return secret::is_secret_node(&n);
            }
            return match self.dom().synthetic(i) {
                Some(e) => secret::named(self.state, &self.inst, &json!(e.frame_id), &json!(e.selector)).await,
                None => false,
            };
        }
        let Some(q) = at.as_str().map(str::trim).filter(|q| !q.is_empty()) else { return false };
        match t.latest.as_ref().map_or(Picked::None, |v| v.pick(q, want)) {
            Picked::One(i) => known(i),
            Picked::Many(ls) => ls.iter().any(|l: &page::Line| l.secret),
            // Not seen yet: the page is asked for it by its words.
            Picked::None if live => self.search(q, 12).await.is_ok_and(|(_, hits)| hits.iter().any(|h| secret::is_secret_node(&h.node))),
            Picked::None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_call_does_is_told_by_the_names_on_the_page() {
        use crate::permissions::acts::{DELETES, POSTS, SPENDS};
        let line = |index: u64, role: &str, name: &str| page::Line { index: Some(index), role: role.into(), name: name.into(), ..Default::default() };
        let lines = vec![line(1, "textbox", "Search"), line(2, "button", "Buy now"), line(3, "textbox", "Address"), line(4, "button", "Place order"), line(5, "textbox", "Message"), line(6, "button", "Send"), line(7, "button", "Yes")];
        let seen: std::collections::BTreeMap<u64, page::Line> = lines.iter().map(|l| (l.index.unwrap(), l.clone())).collect();
        let view = page::View { title: "Delete the list?".into(), lines, ..Default::default() };
        let acts = |v: Value| acts_on(Some(&view), &seen, &parse_call(&v).unwrap(), "Are you sure you want to delete the list for good?");
        assert_eq!(acts(json!({"action": "click", "index": 4})), [SPENDS]);
        assert_eq!(acts(json!({"action": "click", "target": "Place order"})), [SPENDS]);
        assert_eq!(acts(json!({"action": "click", "index": 7})), [DELETES]);
        assert_eq!(acts(json!({"action": "fill", "fields": {"Address": "here"}, "submit": true})), [SPENDS]);
        assert_eq!(acts(json!({"action": "batch", "steps": [{"action": "input", "index": 5, "text": "hi"}, {"action": "send_keys", "keys": "Enter"}]})), [POSTS]);
        assert!(acts(json!({"action": "batch", "steps": [{"action": "input", "index": 1, "text": "hats"}, {"action": "send_keys", "keys": "Enter"}]})).is_empty());
        assert!(acts(json!({"action": "click", "index": 5})).is_empty());
        assert_eq!(acts(json!({"action": "fetch", "url": "https://x.example/a", "method": "POST"})), [POSTS]);
        // Of a page nobody has looked at, the call's own words tell.
        assert_eq!(acts_on(None, &Default::default(), &parse_call(&json!({"action": "click", "target": "Buy now"})).unwrap(), ""), [SPENDS]);
        assert_eq!(acts(json!({"action": "resolve_dialog", "accept": true})), [DELETES]);
        assert!(acts(json!({"action": "resolve_dialog", "accept": false})).is_empty());
    }

    #[test]
    fn a_secret_is_dots_wherever_the_call_says_it() {
        let hide = |v: Value| masked(&v, &["hunter2".to_string(), "1234".to_string()]);
        assert_eq!(hide(json!({"action": "input", "index": 1234, "text": "hunter2"})), json!({"action": "input", "index": 1234, "text": DOTS}));
        assert_eq!(
            hide(json!({"action": "fill", "params": {"fields": {"User": "ann", "Password": "hunter2", "PIN": 1234}}})),
            json!({"action": "fill", "params": {"fields": {"User": "ann", "Password": DOTS, "PIN": DOTS}}})
        );
        // Params sent as text are read, not passed over.
        assert_eq!(hide(json!({"action": "input", "params": "{\"text\": \"hunter2\"}"})), json!({"action": "input", "params": {"text": DOTS}}));
    }
}
