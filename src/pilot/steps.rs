//! Several steps in one call: `fill`, `batch`, and choosing from a dropdown
//! the page built itself. Each stops at the first step that fails and says
//! what was done and what was not.

use super::aim::{as_index, Picked, Want};
use super::page::{cap, Change, Line};
use super::watch::{change_within, Watch};
use super::{on, Drive, Outcome};
use crate::browser::actions::builtin::input::something_has_the_focus;
use crate::browser::input::hands::{list_told, part_of, Hands, HELD};
use crate::browser::input::WINDMOUSE_ACTIONS;
use crate::browser::traits::IndexSource;
use crate::tools::browser::{parse_call, Call};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

/// Steps that change the page as a whole: the next one waits for it.
const PAGE_STEPS: &[&str] = &[
    "click", "input", "select_dropdown", "upload_file", "navigate", "go_back", "switch", "close", "search", "send_keys", "fill",
    "scroll", "find_text", "mouse_click", "mouse_drag", "drag_native", "resolve_dialog",
];
/// Half gestures and timed input: run back to back, as the engine's batch does.
pub(super) const RAW_STEPS: &[&str] = &[
    "mouse_move", "mouse_click", "mouse_down", "mouse_up", "mouse_hold", "mouse_drag", "drag_native", "mouse_wheel", "touch_swipe", "touch_tap",
    "key_press", "key_hold", "key_down", "key_up", "type_paced", "wait_for_visual_change", "wait",
];

/// Where everything that scrolls stands, whether the page can go further
/// that way, and the largest area on screen that can.
const SCROLL_JS: &str = r#"(down) => {
  const room = (e) => down ? e.scrollHeight - e.clientHeight - e.scrollTop > 1 : e.scrollTop > 1;
  const root = document.scrollingElement || document.documentElement;
  let sum = 0, area = null, most = 0;
  const visit = (r) => {
    for (const e of r.querySelectorAll('*')) {
      if (e.shadowRoot) visit(e.shadowRoot);
      if (e.scrollHeight - e.clientHeight < 2 || e === root) continue;
      sum += Math.round(e.scrollTop);
      if (e === document.body || !/auto|scroll|overlay/.test(getComputedStyle(e).overflowY) || !room(e)) continue;
      const b = e.getBoundingClientRect();
      const x0 = Math.max(0, b.left), x1 = Math.min(innerWidth, b.right), y0 = Math.max(0, b.top), y1 = Math.min(innerHeight, b.bottom);
      const size = Math.max(0, x1 - x0) * Math.max(0, y1 - y0);
      if (size > most) {
        most = size;
        const name = e.getAttribute('aria-label') || e.id || (e.innerText || '').trim().slice(0, 40).replace(/\s+/g, ' ');
        area = { x: Math.round((x0 + x1) / 2), y: Math.round((y0 + y1) / 2), h: e.clientHeight, name };
      }
    }
  };
  visit(document);
  const fixed = [document.documentElement, document.body].some((e) => e && /hidden|clip/.test(getComputedStyle(e).overflowY));
  return { sum: sum + Math.round(scrollY), page: room(root) && !fixed, area, url: location.href };
}"#;

const NOTHING_SCROLLED: &str = "Nothing scrolled";
/// Seconds `scroll {until}` goes on for in one call.
const LOOK_FOR: f64 = 30.0;
/// How long the end of a page is given to grow.
const MORE_COMES: Duration = Duration::from_millis(1500);

fn call(action: &str, params: Value) -> Call {
    Call { action: action.into(), params: params.as_object().cloned().unwrap_or_default(), timeout: None }
}

/// `true`, `"on"`, `"checked"`: a yes or no for a checkbox.
fn yes_no(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" | "checked" | "check" => Some(true),
            "false" | "no" | "off" | "unchecked" | "uncheck" | "" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_f64().map(|n| n != 0.0),
        _ => None,
    }
}

pub(super) fn as_text(v: &Value) -> String {
    v.as_str().map_or_else(|| if v.is_null() { String::new() } else { v.to_string() }, str::to_string)
}

/// What `fill` sets: each field as it is named, and its value.
pub(super) fn fields_of(c: &Call) -> Vec<(Value, Value)> {
    match c.params.get("fields") {
        Some(Value::Object(m)) => m.iter().map(|(k, v)| (json!(k), v.clone())).collect(),
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|f| {
                let o = f.as_object()?;
                let get = |ks: &[&str]| ks.iter().find_map(|k| o.get(*k)).cloned();
                Some((get(&["target", "index", "field", "label", "name"])?, get(&["value", "text", "checked", "option", "path"]).unwrap_or(Value::Null)))
            })
            .collect(),
        _ => Vec::new(),
    }
}

impl Drive<'_> {
    pub(super) fn line(&self, index: u64) -> Option<Line> {
        let t = self.inst.focused_target()?;
        self.tab(&t).seen.get(&index).cloned()
    }

    /// `input` with no field named is for what has the keyboard, as when a
    /// person types: an editor that is only drawn has no other.
    pub(super) async fn at_the_focus(&self, call: &mut Call) -> Result<(), String> {
        if ["index", "frame_id", "selector"].iter().any(|k| call.params.contains_key(*k)) {
            return Ok(());
        }
        let page = self.focused().await?;
        if !something_has_the_focus(&page).await && !self.view().await?.takes_keys {
            return Err("nothing on the page has the focus, so nothing was typed: name the field (target), or click where the text goes first".into());
        }
        call.params.insert("index".into(), json!(0));
        Ok(())
    }

    pub(super) fn disabled(&self, call: &Call) -> bool {
        call.params.get("index").and_then(as_index).and_then(|i| self.line(i)).is_some_and(|l| l.text.contains(" disabled"))
    }

    fn is_select(&self, index: u64) -> bool {
        self.dom().engine_node(index).is_ok_and(|n| n.tag == "select")
    }

    /// `select_dropdown`: a native one by its option, any other as a person
    /// does it: open it and click the option.
    pub(super) async fn select(&self, c: &Call, notes: &mut Vec<String>) -> Outcome {
        let index = c.params.get("index").and_then(as_index).unwrap_or(0);
        let text = c.params.get("text").map(as_text).unwrap_or_default();
        if self.disabled(c) {
            return Outcome::failed("that dropdown is disabled; nothing chosen");
        }
        if index == 0 || self.is_select(index) || self.dom().is_synthetic(index) {
            return self.send(c).await;
        }
        match self.choose(index, &text, notes).await {
            Ok(o) => o,
            Err(why) => {
                // A list that is always there: the engine's own way.
                let o = self.send(c).await;
                if o.ok { o } else { Outcome::failed(why) }
            }
        }
    }

    async fn rest(&self) {
        if let Ok(page) = self.focused().await {
            Watch::open(self.state, &self.inst, &page).settle(self.state).await;
        }
    }

    async fn choose(&self, index: u64, text: &str, notes: &mut Vec<String>) -> Result<Outcome, String> {
        let before = self.look().await?.0;
        let open = self.send(&call("click", json!({"index": index}))).await;
        if !open.ok {
            return Err(open.text());
        }
        self.rest().await;
        let mut now = self.look().await?.0;
        for typed in [false, true] {
            if typed {
                // A combobox that lists what matches what is typed.
                let field = now.line(index).or(before.line(index)).cloned();
                if !field.is_some_and(|l| matches!(l.role.as_str(), "combobox" | "textbox" | "searchbox")) {
                    break;
                }
                let o = self.send(&call("input", json!({"index": index, "text": text}))).await;
                if !o.ok {
                    break;
                }
                self.rest().await;
                now = self.look().await?.0;
            }
            // What opening it brought up, or options that were there.
            let fresh = Change::between(&before, &now).lines;
            let mut offered = (*now).clone();
            offered.lines.retain(|l| {
                l.index != Some(index) && (matches!(l.role.as_str(), "option" | "menuitem" | "menuitemradio" | "menuitemcheckbox" | "treeitem") || fresh.iter().any(|f| f.index.is_some() && f.index == l.index))
            });
            offered.cells.retain(|l| !before.cells.iter().any(|b| b.index == l.index));
            match offered.pick(text, Want::Any) {
                Picked::One(i) => {
                    let o = self.send(&call("click", json!({"index": i}))).await;
                    if !o.ok {
                        return Err(o.text());
                    }
                    let name = now.line(i).map(|l| l.name.clone()).unwrap_or_default();
                    return Ok(Outcome::done(format!("Chose \"{name}\"")));
                }
                Picked::Many(ls) => {
                    let list: Vec<String> = ls.iter().take(8).map(Line::show).collect();
                    return Err(format!("{} options match \"{text}\":\n{}", ls.len(), list.join("\n")));
                }
                Picked::None => {
                    let names: Vec<String> = offered.lines.iter().filter(|l| l.index.is_some() && !l.name.is_empty()).take(15).map(|l| cap(&l.name, 40)).collect();
                    if typed || names.len() > 1 {
                        notes.push(format!("options now: {}", names.join(" | ")));
                    }
                }
            }
        }
        Err(format!("the dropdown is open but has no option \"{text}\""))
    }

    /// Set one field, whatever kind it is.
    async fn set(&self, target: &Value, value: &Value, notes: &mut Vec<String>) -> Outcome {
        let (from, told) = (Instant::now(), notes.len());
        self.judged.lock().unwrap().clear();
        let meant = call("input", json!({"target": target, "text": as_text(value)}));
        let mut again = false;
        loop {
            self.at_once(again);
            let o = self.set_once(target, value, notes).await;
            self.at_once(false);
            if again && from.elapsed() > super::AGAIN || !super::unmoved(&meant, &o) {
                return o;
            }
            again = true;
            notes.truncate(told);
        }
    }

    async fn set_once(&self, target: &Value, value: &Value, notes: &mut Vec<String>) -> Outcome {
        let want = if as_index(target).is_some() { Want::Any } else { Want::Field };
        let index = match self.now(target, want).await {
            Ok(i) => i,
            Err(e) => {
                // `Plan: Team`, where Team is one of a group of choices.
                let named = value.as_str().filter(|v| yes_no(&json!(v)).is_none()).unwrap_or("");
                let group = target.as_str().unwrap_or("");
                let picked = match self.view().await {
                    Ok(v) if !named.is_empty() => {
                        let radio = |i: &u64| v.line(*i).is_some_and(|l| matches!(l.role.as_str(), "radio" | "checkbox" | "tab" | "option" | "button"));
                        match v.pick(named, Want::Field) {
                            Picked::One(i) if radio(&i) => Some(i),
                            Picked::Many(_) => match v.pick(&format!("{named} {group}"), Want::Field) {
                                Picked::One(i) if radio(&i) => Some(i),
                                _ => None,
                            },
                            _ => None,
                        }
                    }
                    _ => None,
                };
                // Or the file input behind a button.
                let file = value.as_str().is_some_and(|p| p.contains('/') && std::path::Path::new(p).is_file());
                match picked {
                    Some(i) => return self.toggle(i, true).await,
                    None if file => match self.meant(target, Want::File).await.or(self.meant(target, Want::Any).await) {
                        Ok(i) => i,
                        Err(_) => return Outcome::failed(e),
                    },
                    None => return Outcome::failed(e),
                }
            }
        };
        // One found by its words has just been looked at.
        let index = if as_index(target).is_some() {
            let mut c = call("input", json!({"index": index}));
            if let Err(e) = self.aim(&mut c, notes).await {
                return Outcome::failed(e);
            }
            c.params.get("index").and_then(as_index).unwrap_or(index)
        } else {
            index
        };
        let line = self.line(index).unwrap_or_default();
        match line.role.as_str() {
            "checkbox" | "switch" | "radio" | "menuitemcheckbox" | "menuitemradio" => match yes_no(value) {
                Some(b) => self.toggle(index, b).await,
                None => Outcome::failed(format!("\"{}\" is a {}: its value is true or false", line.name, line.role)),
            },
            "file" => self.send(&call("upload_file", json!({"index": index, "path": as_text(value)}))).await,
            _ if value.as_str().is_some_and(|p| p.contains('/') && std::path::Path::new(p).is_file()) && !line.is_field() => {
                self.send(&call("upload_file", json!({"index": index, "path": as_text(value)}))).await
            }
            role => {
                let mut c = call("input", json!({"index": index, "text": as_text(value), "clear": true}));
                if self.disabled(&c) {
                    return Outcome::failed(format!("\"{}\" is disabled", line.name));
                }
                let own_list = !self.is_select(index) && !self.dom().is_synthetic(index) && matches!(role, "combobox" | "listbox" | "button" | "clickable");
                if self.is_select(index) || role == "select" || own_list {
                    c = call("select_dropdown", json!({"index": index, "text": as_text(value)}));
                    return self.select(&c, notes).await;
                }
                self.send(&c).await
            }
        }
    }

    async fn toggle(&self, index: u64, to: bool) -> Outcome {
        let checked = self.line(index).is_some_and(|l| l.text.contains(" checked"));
        if checked == to {
            return Outcome::done(if to { "already checked" } else { "already unchecked" });
        }
        self.send(&call("click", json!({"index": index}))).await
    }

    /// `scroll`: the page, or the element with `index`. Where the page itself
    /// has nowhere to go and an area on it has, that area moves, as a wheel
    /// over it would; when nothing moves, that is what is said.
    pub(super) async fn scroll(&self, c: &Call) -> Outcome {
        match c.params.get("until").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => self.scroll_until(text, c).await,
            None => self.scroll_once(c).await,
        }
    }

    /// Scroll on until `text` is there, through what the page loads or draws
    /// only when it is reached.
    async fn scroll_until(&self, text: &str, c: &Call) -> Outcome {
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return Outcome::failed(e),
        };
        let mut watch = Watch::open(self.state, &self.inst, &page).brief();
        let mut c = c.clone();
        c.params.shift_remove("until");
        // Less than a whole view: a row on the edge is seen whole.
        c.params.entry("pages").or_insert(json!(0.9));
        let way = if c.params.get("down").is_none_or(on) { "down" } else { "up" };
        let time = c.timeout.as_ref().and_then(Value::as_f64).filter(|s| *s > 0.0).unwrap_or(LOOK_FOR);
        let (t0, mut steps, mut end, mut quiet) = (Instant::now(), 0, None, false);
        loop {
            let (there, unseen) = self.on_page(text).await;
            if there == Some(true) {
                let to = call("find_text", json!({"text": text}));
                let mut o = self.find_text(&to).await;
                if !o.ok {
                    o = Outcome::done(format!("\"{text}\" is there"));
                }
                if let (true, Some(Value::String(said))) = (steps > 0, o.body.get_mut("extracted_content")) {
                    said.push_str(&format!(", after scrolling {way} {steps} times"));
                }
                return o;
            }
            if watch.blocked(self.state) || watch.went {
                return Outcome::failed(format!("stopped after scrolling {way} {steps} times: {}", if watch.went { "the page changed to another" } else { "a dialog opened" }));
            }
            if self.state.ext::<Hands>().held() {
                return Outcome::done(format!("{HELD} \"{text}\" had not come up after scrolling {way} {steps} times; the same call goes on from here."));
            }
            if t0.elapsed().as_secs_f64() > time {
                return Outcome::failed(format!("\"{text}\" did not come up in {steps} steps {way} ({time} s), and there is more: the same call goes on from here{unseen}"));
            }
            let o = self.scroll_once(&c).await;
            if !o.ok {
                return o;
            }
            // More may be on its way, from the network or a timer of the page.
            watch.settle(self.state).await;
            if o.text().starts_with(NOTHING_SCROLLED) {
                if quiet {
                    return Outcome::failed(format!("\"{text}\" did not come up: this is the end, after scrolling {way} {steps} times{unseen}"));
                }
                let since: Instant = *end.get_or_insert_with(Instant::now);
                let left = MORE_COMES.saturating_sub(since.elapsed());
                // What came before anybody waited for it is found by one more.
                quiet = left.is_zero() || !change_within(&page, left).await.unwrap_or(true);
                continue;
            }
            (steps, end, quiet) = (steps + 1, None, false);
        }
    }

    /// Of something that was not found: how to look further, where the page
    /// goes on.
    pub(super) async fn more_below(&self, what: &str) -> String {
        let Ok(page) = self.focused().await else { return String::new() };
        let at = page.evaluate(&format!("({SCROLL_JS})(true)")).await.unwrap_or(Value::Null);
        if at["page"] != json!(true) && !at["area"].is_object() {
            return String::new();
        }
        format!("\nMore may load further down: scroll{} goes on until it is there", json!({"until": what}))
    }

    /// One scroll of the page, or of what scrolls in it.
    async fn scroll_once(&self, c: &Call) -> Outcome {
        let down = c.params.get("down").is_none_or(on);
        let index = c.params.get("index").and_then(super::aim::as_index).filter(|i| *i > 0);
        // What scrolls inside another site's frame cannot be seen from here.
        let frame = index.is_some_and(|i| {
            self.dom().is_synthetic(i) || self.dom().engine_node(i).is_ok_and(|n| matches!(n.tag.as_str(), "iframe" | "frame"))
        });
        let at = || async {
            let page = self.focused().await.ok()?;
            page.evaluate(&format!("({SCROLL_JS})({down})")).await.ok().filter(Value::is_object)
        };
        let Some(before) = (if frame { None } else { at().await }) else { return self.send(c).await };
        let area = before.get("area").filter(|a| index.is_none() && before["page"] == json!(false) && a.is_object());
        let mut o = match area {
            Some(a) => {
                let pages = c.params.get("pages").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.05, 50.0);
                let dy = a["h"].as_f64().unwrap_or(400.0) * pages * if down { 1.0 } else { -1.0 };
                let mut o = self.send(&call("mouse_wheel", json!({"x": a["x"], "y": a["y"], "dx": 0, "dy": dy.round()}))).await;
                if o.ok {
                    let said = format!("Scrolled {} the area \"{}\"; the page itself does not scroll", if down { "down" } else { "up" }, a["name"].as_str().unwrap_or(""));
                    o.body.insert("extracted_content".into(), json!(said));
                }
                o
            }
            None => self.send(c).await,
        };
        if !o.ok {
            return o;
        }
        // A wheel's effect takes a frame or two.
        for _ in 0..10 {
            match at().await {
                Some(now) if now["sum"] == before["sum"] && now["url"] == before["url"] => tokio::time::sleep(Duration::from_millis(30)).await,
                _ => return o,
            }
        }
        let way = if down { "down" } else { "up" };
        o.body.insert("extracted_content".into(), json!(format!("{NOTHING_SCROLLED}: there is no further {way} to go")));
        o.body.shift_remove("long_term_memory");
        o
    }

    /// `fill {fields, submit?}`.
    pub(super) async fn fill(&self, c: &Call, watch: &mut Watch, notes: &mut Vec<String>) -> Outcome {
        let fields = fields_of(c);
        if fields.is_empty() {
            return Outcome::failed("fill needs fields: {\"Email\": \"a@b.c\", \"I agree\": true} (names as on the page, or [index] numbers)");
        }
        let name = |t: &Value| t.as_str().map_or_else(|| format!("[{t}]"), str::to_string);
        let mut set: Vec<String> = Vec::new();
        for (i, (target, value)) in fields.iter().enumerate() {
            let o = self.set(target, value, notes).await;
            if !o.ok {
                let left: Vec<String> = fields[i + 1..].iter().map(|(t, _)| name(t)).collect();
                let left = if left.is_empty() { String::new() } else { format!("; not reached: {}", left.join(", ")) };
                let done = if set.is_empty() { "nothing set".to_string() } else { format!("set: {}", set.join(", ")) };
                return Outcome::failed(format!("{}: {}\n{done}{left}", name(target), o.text()));
            }
            let part = part_of(o.text().trim()).map(|p| p.trim_end_matches('.').to_string());
            let left: Vec<String> = fields[i + 1..].iter().map(|(t, _)| name(t)).collect();
            let submits = c.params.get("submit").is_some_and(on);
            if part.is_some() || self.state.ext::<Hands>().held() && (submits || !left.is_empty()) {
                let mut said = Vec::new();
                if part.is_none() {
                    set.push(name(target));
                }
                if !set.is_empty() {
                    said.push(format!("set: {}", set.join(", ")));
                }
                if let Some(part) = part {
                    said.push(format!("{}: {part}", name(target)));
                }
                if !left.is_empty() {
                    said.push(format!("not reached: {}", left.join(", ")));
                }
                if submits {
                    said.push("not submitted".into());
                }
                return Outcome::done(format!("{HELD} {}.", said.join("; ")));
            }
            if o.text().contains("differs from typed text") {
                notes.push(format!("{}: {}", name(target), o.text().lines().find(|l| l.contains("differs from typed text")).unwrap_or("")));
            }
            set.push(name(target));
            watch.breathe(self.state).await;
            if watch.went || !watch.dialogs.is_empty() {
                let left = fields.len() - i - 1;
                if left > 0 {
                    return Outcome::failed(format!("stopped after {}: {} ({left} fields not reached)", name(target), if watch.went { "the page changed to another" } else { "a dialog opened" }));
                }
            }
        }
        let said = format!("Set {}", set.join(", "));
        let mut then = match c.params.get("submit") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => return Outcome::done(said),
            // Enter in the last field, as a person would.
            Some(Value::Bool(true)) => call("send_keys", json!({"keys": "Enter"})),
            Some(v) => call("click", json!({"target": v})),
        };
        if let Err(e) = self.aim(&mut then, notes).await {
            return Outcome::failed(format!("{said}; not submitted: {e}"));
        }
        let o = self.send(&then).await;
        if o.ok { Outcome::done(format!("{said}. {}", o.text())) } else { Outcome::failed(format!("{said}; not submitted: {}", o.text())) }
    }

    /// `batch {steps, fast?}`: every step may be anything the tool can do.
    pub(super) async fn batch(&self, c: &Call, watch: &mut Watch, notes: &mut Vec<String>) -> Outcome {
        let steps = c.params.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut parsed: Vec<Call> = steps.iter().filter_map(|s| parse_call(s).ok()).collect();
        let fast = c.params.get("fast").is_some_and(on);
        // What only this layer knows, which the daemon would leave out.
        let ours = |s: &Call| ["target", "to", "from", "for", "gone", "still"].iter().any(|k| s.params.contains_key(*k));
        let raw = |s: &Call| (fast || RAW_STEPS.contains(&s.action.as_str())) && !ours(s);
        // Timed input runs in the daemon, with nothing in between.
        if parsed.len() != steps.len() || parsed.is_empty() || parsed.iter().all(raw) {
            if let Some(why) = parsed.first().and_then(|s| watch.ground.unforeseen(self.state, &s.action, &s.params)) {
                return Outcome::failed(format!("step 1: {why}"));
            }
            let ran: Vec<String> = parsed.iter().map(|s| s.action.clone()).collect();
            let mut c = c.clone();
            if parsed.len() == steps.len() {
                // As they were read: a step may be written flat, too.
                let step = |s: Call| {
                    let mut one = json!({"action": s.action, "params": s.params});
                    if let Some(t) = s.timeout {
                        one["timeout"] = t;
                    }
                    one
                };
                c.params.insert("steps".into(), parsed.into_iter().map(step).collect());
            }
            self.state.ext::<crate::browser::input::heard::Meant>().clear();
            let mut o = self.send(&c).await;
            ran.iter().for_each(|action| watch.ground.after(action));
            // Its report is JSON text.
            if let Some(Ok(Value::Object(mut inner))) = o.body.get("extracted_content").and_then(Value::as_str).map(serde_json::from_str) {
                let ok = inner.get("ok") == Some(&json!(true));
                // Which step it was and why stands in front, as below.
                if let (false, false, Some(ran)) = (ok, inner.contains_key("error"), inner.get("steps").and_then(Value::as_array).cloned()) {
                    let why = ran.last().and_then(|s| s.get("error")).and_then(Value::as_str).filter(|w| !w.is_empty()).unwrap_or(super::NO_REASON);
                    inner.insert("error".into(), json!(format!("step {}: {why}", ran.len())));
                    if ran.len() < steps.len() {
                        inner.insert("not_run".into(), json!(steps.len() - ran.len()));
                    }
                }
                o = Outcome { ok, status: o.status, body: inner };
            }
            return o;
        }
        let hands = self.state.ext::<Hands>();
        let mut held = None;
        let mut done: Vec<Value> = Vec::new();
        let mut ok = true;
        for s in parsed.iter_mut().filter(|s| fast && WINDMOUSE_ACTIONS.contains(&s.action.as_str())) {
            s.params.insert("straight".into(), json!(true));
        }
        for (i, s) in parsed.iter().enumerate() {
            // A key is let go all the same.
            if hands.held() && s.action != "key_up" {
                held = Some(list_told(i, None, parsed.len()));
                break;
            }
            let name = s.action.clone();
            let surprise = watch.ground.unforeseen(self.state, &name, &s.params);
            let (o, extra) = match name.as_str() {
                _ if surprise.is_some() => (Outcome::failed(surprise.unwrap_or_default()), None),
                "batch" => (Outcome::failed("a batch inside a batch: put its steps in this one"), None),
                "state" | "find" | "read" => {
                    let r = match name.as_str() {
                        "state" => self.state_reply(s).await,
                        "find" => self.find_reply(s).await,
                        _ => self.read_reply(s).await,
                    };
                    (if r.is_error { Outcome::failed(r.output.clone()) } else { Outcome::done("see below") }, Some(r.output))
                }
                "fill" => (Box::pin(self.fill(s, watch, notes)).await, None),
                _ => (self.step(s.clone(), notes).await, None),
            };
            if let Some(x) = extra.filter(|_| o.ok) {
                notes.push(format!("step {}: {x}", i + 1));
            }
            let mut entry = Map::new();
            entry.insert("action".into(), json!(name));
            entry.extend(o.body.clone());
            done.push(Value::Object(entry));
            if !o.ok {
                ok = false;
                break;
            }
            watch.ground.after(&name);
            if let Some(part) = part_of(o.text().trim()) {
                held = Some(list_told(i, Some(part), parsed.len()));
                break;
            }
            if PAGE_STEPS.contains(&name.as_str()) && i + 1 < parsed.len() {
                watch.settle(self.state).await;
                if let Ok(now) = self.focused().await {
                    watch.follow(&now, self.state).await;
                }
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        let mut body = Map::new();
        body.insert("ok".into(), json!(ok));
        if !ok && done.len() < parsed.len() {
            body.insert("not_run".into(), json!(parsed.len() - done.len()));
        }
        if let Some(Value::Object(l)) = done.last().filter(|_| !ok) {
            body.insert("error".into(), json!(format!("step {}: {}", done.len(), l.get("error").and_then(Value::as_str).filter(|w| !w.is_empty()).unwrap_or(super::NO_REASON))));
        }
        if let Some(held) = held {
            body.insert("held".into(), json!(held));
        }
        body.insert("steps".into(), json!(done));
        Outcome { ok, status: 200, body }
    }
}
