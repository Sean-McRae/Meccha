//! The browser as the user reads it in the conversation: what the agent
//! did in plain words (`Click "Save"`, `Press ↑ →`), and under it what the
//! page answered, a grid standing as it does on the page.

use crate::browser::input::secret::DOTS;
use crate::browser::sight::HEAD;
use crate::pilot::page::FILLED;
use crate::pilot::watch::{fact, Answer, Fact};
use crate::theme;
use crate::tools::browser::{parse_call, Call};
use serde_json::{Map, Value};
use unicode_width::UnicodeWidthStr;

/// Changed lines shown under an action; the verbose view has more.
const CHANGES: usize = 3;
/// Rows of a grid shown.
const GRID_ROWS: usize = 12;

fn short(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + theme::glyph::ELLIPSIS
    }
}

/// `ArrowUp Control+a` as the keys look on a keyboard: `↑ Ctrl+A`.
fn keycaps(keys: &str) -> String {
    let cap = |k: &str| match k {
        "ArrowUp" | "Up" => "↑".to_string(),
        "ArrowDown" | "Down" => "↓".into(),
        "ArrowLeft" | "Left" => "←".into(),
        "ArrowRight" | "Right" => "→".into(),
        "Control" => "Ctrl".into(),
        "Escape" => "Esc".into(),
        " " | "Space" => "Space".into(),
        k => k.to_string(),
    };
    if keys.trim().is_empty() {
        return "Space".into();
    }
    keys.split_whitespace()
        .map(|k| match k.split_once('+') {
            Some((m, rest)) if !m.is_empty() && !rest.is_empty() => {
                let mut parts: Vec<String> = std::iter::once(m).chain(rest.split('+')).map(cap).collect();
                if let Some(last) = parts.last_mut().filter(|l| l.len() == 1) {
                    *last = last.to_uppercase();
                }
                parts.join("+")
            }
            _ => cap(k),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The address of a tab with nothing in it.
const EMPTY: &str = "about:blank";

/// The address without what every address has.
fn place(url: &str) -> String {
    if url == EMPTY {
        return "an empty tab".into();
    }
    if let Some(path) = url::Url::parse(url).ok().filter(|u| u.scheme() == "file").and_then(|u| u.to_file_path().ok()) {
        return short(&theme::display_path(&path.to_string_lossy(), &std::env::current_dir().unwrap_or_default()), 70);
    }
    let u = url.split_once("://").map_or(url, |(_, r)| r);
    short(u.strip_prefix("www.").unwrap_or(u).trim_end_matches('/'), 70)
}

/// What a call does, in plain words. A typed text is not repeated: it may
/// be a password.
pub fn action_phrase(input: &Value) -> String {
    let Ok(call) = parse_call(input) else {
        return String::new();
    };
    let p: &Map<String, Value> = &call.params;
    let s = |k: &str| p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let n = |k: &str| p.get(k).filter(|v| v.is_number()).map(Value::to_string);
    // As the page names it; the caller's own words where that is not known.
    let named = |at: &str| crate::tools::browser::name_of(input, at).map(|t| format!("\"{}\"", short(&t, 50)));
    // Words that hold the name and say more tell which of several it is; they
    // stand beside the name, never in its place.
    let words = |t: &str| {
        let own = format!("\"{}\"", short(t, 50));
        match crate::tools::browser::name_of(input, t) {
            Some(name) if t.len() > name.len() && t.to_lowercase().contains(&name.to_lowercase()) => format!("\"{}\" ({own})", short(&name, 50)),
            Some(name) => format!("\"{}\"", short(&name, 50)),
            None => own,
        }
    };
    let on = s("target")
        .map(words)
        .or_else(|| n("index").map(|i| named(&i).unwrap_or_else(|| format!("[{i}]"))))
        .or_else(|| {
            let (x, y) = (n("x")?, n("y")?);
            Some(named(&format!("{x}, {y}")).unwrap_or_else(|| format!("({x}, {y})")))
        });
    let between = [n("x1"), n("y1"), n("x2"), n("y2")].into_iter().collect::<Option<Vec<_>>>().map(|v| format!("from ({}, {}) to ({}, {})", v[0], v[1], v[2], v[3]));
    let with = |verb: &str, what: Option<String>| what.map_or_else(|| verb.to_string(), |w| format!("{verb} {w}"));
    let quoted = |k: &str| s(k).map(|t| format!("\"{}\"", short(t, 50)));
    match call.action.as_str() {
        "navigate" => with("Open", s("url").map(place)),
        "search" => with("Search the web for", quoted("query")),
        "go_back" => "Go back".into(),
        "click" | "mouse_click" | "touch_tap" => with("Click", on),
        "mouse_move" => with("Point at", on),
        "input" | "type_paced" => with("Type into", on.or_else(|| Some("the page".into()))),
        "fill" => with("Fill in", p.get("fields").and_then(Value::as_object).map(|f| short(&f.keys().cloned().collect::<Vec<_>>().join(", "), 60))),
        "select_dropdown" => match (quoted("text"), on) {
            (Some(t), Some(o)) => format!("Choose {t} in {o}"),
            (t, o) => with("Choose", t.or(o)),
        },
        // Words, not keys.
        "send_keys" if crate::browser::input::secret::keyed_text("send_keys", p).is_some() => "Type into the page".into(),
        "send_keys" => with("Press", s("keys").map(|k| keycaps(&short(k, 60)))),
        "key_press" | "key_hold" => with(if call.action == "key_hold" { "Hold" } else { "Press" }, p.get("key").and_then(Value::as_str).map(keycaps)),
        "mouse_drag" if s("do").is_some() => match s("do").unwrap_or_default().to_lowercase().replace(['_', '-'], " ").trim() {
            "go on" => "Go on with the drag".into(),
            "put back" => "Put back what was dragged".into(),
            _ => "Let go of what is dragged".into(),
        },
        "mouse_drag" | "drag_native" => match (on, s("to").map(words)) {
            (Some(a), Some(b)) => format!("Drag {a} to {b}"),
            (a, _) => with("Drag", a.or(between)),
        },
        "scroll" | "mouse_wheel" => (if p.get("down") == Some(&Value::Bool(false)) { "Scroll up" } else { "Scroll down" }).into(),
        "find_text" => with("Scroll to", quoted("text")),
        "find" | "search_page" => with("Find", quoted("query").or_else(|| quoted("pattern"))),
        "state" => "Look at the page".into(),
        "read" => "Read the page".into(),
        "shot" => "Take a picture of the page".into(),
        "wait" => match (quoted("for"), quoted("gone")) {
            (Some(t), _) => format!("Wait for {t}"),
            (_, Some(t)) => format!("Wait until {t} is gone"),
            _ if p.get("still").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false))) => "Wait until nothing moves".into(),
            _ => with("Wait", n("seconds").map(|s| format!("{s} s"))),
        },
        "js" | "evaluate" => with("Run", s("code").map(|c| short(c, 60))),
        "batch" => match p.get("steps").and_then(Value::as_array) {
            Some(steps) => {
                let said: Vec<String> = steps.iter().take(3).map(|s| action_phrase(&crate::tools::browser::on_page(input, s))).filter(|s| !s.is_empty()).collect();
                let more = steps.len().saturating_sub(said.len());
                let more = if more > 0 { format!(", +{more} more") } else { String::new() };
                short(&format!("{}{more}", said.join(", ")), 90)
            }
            None => "Several steps".into(),
        },
        "upload_file" => with("Upload", s("path").map(|p| short(p.rsplit('/').next().unwrap_or(p), 50))),
        "mouse_down" => with("Press the mouse at", on),
        "mouse_up" => with("Release the mouse at", on),
        "mouse_hold" => with("Hold the mouse on", on),
        "touch_swipe" => with("Swipe", between),
        "key_down" => with("Hold down", s("key").map(keycaps)),
        "key_up" => with("Release", s("key").map(keycaps)),
        "dropdown_options" => with("List the choices of", on),
        "element_bounds" => with("Measure", on),
        "viewport_size" => "Measure the window".into(),
        "find_elements" => with("Find", quoted("selector")),
        "screenshot" => "Take a picture of the page".into(),
        "save_as_pdf" => "Save the page as a PDF".into(),
        "stop_loading" => "Stop loading".into(),
        "wait_for_visual_change" => "Wait for the page to change".into(),
        "dialog_mode" => with("Set how dialogs are answered:", s("mode").map(str::to_string)),
        "resolve_dialog" => (if p.get("accept") == Some(&Value::Bool(false)) { "Dismiss the dialog" } else { "Answer the dialog with OK" }).into(),
        "decode" => "Read the code in the picture".into(),
        "diff" => "Compare two pictures".into(),
        "align" => "Line up two pictures".into(),
        "frames" => "List the frames".into(),
        "focus" => "See what has the keyboard".into(),
        "apis" => "List the page's requests".into(),
        "console" => "Read the page's console".into(),
        "downloads" => "List the downloads".into(),
        "events" => "See what happened in all tabs".into(),
        "history" => "Look at the last steps".into(),
        "fetch" => with("Fetch", s("url").map(place)),
        "handoff" => with("Hand the browser to", s("to").map(str::to_string)),
        "read_file" => with("Read", s("file_name").map(str::to_string)),
        "write_file" => with("Write", s("file_name").map(str::to_string)),
        "replace_file" => with("Change", s("file_name").map(str::to_string)),
        "tabs" => "List the tabs".into(),
        "switch" => with("Go to tab", s("tab_id").map(str::to_string)),
        "close" => "Close the tab".into(),
        "stop" => "Close the browser".into(),
        "start" => "Open the browser".into(),
        "help" => with("Look up", s("about").map(str::to_string)),
        _ => crate::tools::browser::call_label(input),
    }
}

/// [`action_phrase`] for the transcript: what acts on a page says on which
/// site.
pub fn header(input: &Value) -> String {
    let said = action_phrase(input);
    let acts = parse_call(input).is_ok_and(|c| !matches!(c.action.as_str(), "navigate" | "search" | "fetch")) && !crate::tools::browser::is_read_only(input);
    match crate::tools::browser::site_names(input).as_slice() {
        sites if acts && !sites.is_empty() => format!("{said} · {}", sites.join(", ")),
        _ => said,
    }
}

/// What a reply comes to, told apart: what the call answered, what it set
/// off, where the browser is now, and what is different on the page. One
/// reading for every action, so nothing the agent is told in passing (a
/// dialog, a refused request, a file) is lost on the way to the user.
#[derive(Default)]
struct Told<'a> {
    error: Option<String>,
    answer: Map<String, Value>,
    /// The answer when it is no object (the list of tabs).
    list: Vec<Value>,
    /// The browser itself was opened anew.
    reopened: Option<&'a str>,
    facts: Vec<Fact>,
    /// What happened besides, in this tab or another ([`HEAD`]).
    besides: Vec<&'a str>,
    /// The page put something else into a field than was typed.
    differs: Vec<String>,
    options: Option<&'a str>,
    /// Title and address of the page an action led to.
    page: Option<(&'a str, &'a str)>,
    moved: Option<&'a str>,
    tabs: Vec<&'a str>,
    changes: Vec<&'a str>,
    /// The page's own lines, when all of it was shown.
    shown: Vec<&'a str>,
    /// The page stayed as it was.
    quiet: bool,
    /// Anything that is not one of these.
    rest: Vec<&'a str>,
}

impl<'a> Told<'a> {
    fn read(output: &'a str) -> Told<'a> {
        let out = crate::security::provenance::body(output);
        let mut t = Told::default();
        let mut lines = out.lines().peekable();
        lines.next_if(|l| l.strip_prefix("HTTP ").is_some_and(|c| c.bytes().all(|b| b.is_ascii_digit())));
        match lines.peek().and_then(|l| serde_json::from_str(l).ok()) {
            Some(Value::Object(m)) => t.answer = m,
            Some(Value::Array(a)) => t.list = a,
            _ => {}
        }
        if !t.answer.is_empty() || !t.list.is_empty() || lines.peek().is_some_and(|l| matches!(*l, "{}" | "[]")) {
            lines.next();
        }
        let said = |k: &str| t.answer.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        // A long text stands below the answer (`<error: below>`).
        let below = |k: &str| {
            let (_, text) = out.split_once(&format!("\n--- {k} ---\n"))?;
            Some(text.split("\n--- ").next().unwrap_or(text).to_string())
        };
        let said = |k: &str| said(k).and_then(|v| if v == format!("<{k}: below>") { below(k) } else { Some(v.to_string()) });
        // Where `error` is one word, the sentence is in `message`.
        t.error = said("error").filter(|e| e.contains(' ')).or_else(|| said("message")).or_else(|| said("error"));
        // Which part of the reply a line stands in. Only the first holds
        // facts: from there on it is the page that speaks.
        let (mut head, mut changes, mut page) = (true, false, false);
        for l in lines {
            if let Some(what) = l.strip_prefix("--- ") {
                (head, changes, page) = (false, what == "changes ---", what.starts_with("page"));
                if let Some(p) = what.strip_prefix("page: ") {
                    let p = p.trim_end_matches(" ---");
                    // `Title http://…`: the title, and where it is.
                    t.page = Some(p.rsplit_once(' ').unwrap_or(("", p)));
                }
                continue;
            }
            if l.trim().is_empty() {
                continue;
            }
            if changes {
                t.changes.push(l);
            } else if page {
                t.shown.push(l);
            } else if !head {
                t.rest.push(l);
            } else if l == HEAD || l.starts_with("… ") && l.ends_with(" shows them)") {
                // Its lines follow, or are the agent's to ask for.
            } else if let Some(f) = fact(l.strip_prefix("- this tab: ").unwrap_or(l)) {
                t.facts.push(f);
            } else if let Some(what) = l.strip_prefix("- ") {
                t.besides.push(what);
            } else if let Some(at) = l.strip_prefix("now at ") {
                t.moved = Some(at);
            } else if l.starts_with(crate::tools::browser::REOPENED) {
                t.reopened = Some(l);
            } else if let Some((_, url)) = l.strip_prefix("new tab ").and_then(|l| l.split_once(": ")) {
                t.tabs.push(url.split(" (switch").next().unwrap_or(url));
            } else if let Some(o) = l.strip_prefix("options now: ") {
                t.options = Some(o);
            } else if l.starts_with("no visible change") {
                t.quiet = true;
            } else if let Some(x) = l.split_once("actual value ").and_then(|(_, r)| r.split_once(" differs from typed text")) {
                t.differs.push(format!("The page made it {}", x.0));
            } else if l.starts_with("step ") {
                // A look taken on the way, for the agent.
                head = false;
            } else {
                t.rest.push(l);
            }
        }
        if let Some(note) = said("extracted_content").as_deref().and_then(|c| c.split_once("actual value ")).and_then(|(_, r)| r.split_once(" differs from typed text")) {
            t.differs.push(format!("The page made it {}", note.0));
        }
        t
    }

    fn said(&self, k: &str) -> Option<&str> {
        self.answer.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    }
}

/// How much a changed line matters to who watches: what the page says about
/// itself first, then what was refused, then its text, then its controls.
fn weight(line: &str, control: Option<&Control>) -> u8 {
    match control {
        _ if line.starts_with("alert") => 0,
        Some(c) if c.invalid => 1,
        _ if line.starts_with("dialog") => 1,
        None => 2,
        Some(_) => 3,
    }
}

/// One control as the page view prints it: `textbox "Email" = "a@b.c" invalid`.
struct Control<'a> {
    role: &'a str,
    name: &'a str,
    value: Option<&'a str>,
    invalid: bool,
    rest: &'a str,
}

fn control(line: &str) -> Option<Control<'_>> {
    let (role, r) = line.split_once(" \"")?;
    if role.is_empty() || !role.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
        return None;
    }
    // A name may hold quotes: it ends where a state or a value begins.
    let end = r.match_indices('"').map(|(i, _)| i).find(|i| matches!(r[i + 1..].chars().next(), None | Some(' ')))?;
    let (name, rest) = (&r[..end], r[end + 1..].trim_start());
    let value = rest.strip_prefix("= \"").map(|v| v.rfind('"').map_or(v, |e| &v[..e]));
    let states = rest.rsplit('"').next().unwrap_or("");
    Some(Control { role, name, value, invalid: states.split(' ').any(|w| w == "invalid"), rest })
}

/// A changed line without the handle the agent uses, and a field as a
/// person reads one: `Email: a@b.c`, `I agree: checked`.
fn plain(line: &str) -> String {
    let Some(c) = control(line) else {
        // `## Comments`: a heading.
        return line.strip_prefix("clickable ").unwrap_or(line.trim_start_matches('#').trim_start()).to_string();
    };
    let states = c.rest.rsplit('"').next().unwrap_or("");
    let mut said = match c.role {
        "checkbox" | "radio" | "switch" | "menuitemcheckbox" | "menuitemradio" => {
            let on = if states.contains("unchecked") { "unchecked" } else if states.contains("partly") { "partly checked" } else { "checked" };
            format!("{}: {on}", c.name)
        }
        "textbox" | "searchbox" | "combobox" | "select" | "spinbutton" | "slider" | "date" | "time" | "datetime-local" | "month" | "week" | "color"
        | "password" | "listbox" | "file" => {
            let value = c.value.map(|v| if v == FILLED { DOTS } else { v });
            format!("{}: {}", c.name, value.unwrap_or("empty"))
        }
        "clickable" => c.name.to_string(),
        role => format!("{role} \"{}\"{}", c.name, if states.split(' ').any(|w| w == "disabled") { " disabled" } else { "" }),
    };
    if c.invalid {
        said.push_str(" · invalid");
    }
    said
}

/// The controls the call itself set: their new state is no news.
fn set_by(call: &Call, index: Option<&str>, name: &str) -> bool {
    let bare = |s: &str| s.trim().trim_end_matches(['*', ':', ' ']).to_lowercase();
    let is = |v: &Value| match v {
        Value::Number(n) => index == Some(n.to_string().as_str()),
        Value::String(s) => index == Some(s.trim_matches(['[', ']'])) || !bare(s).is_empty() && (bare(name).contains(&bare(s)) || !bare(name).is_empty() && bare(s).contains(&bare(name))),
        _ => false,
    };
    let of = |keys: &[&str]| keys.iter().any(|k| call.params.get(*k).is_some_and(is));
    match call.action.as_str() {
        "input" | "select_dropdown" | "upload_file" | "type_paced" => of(&["target", "index"]),
        "fill" => match call.params.get("fields") {
            Some(Value::Object(f)) => f.keys().any(|k| is(&Value::from(k.as_str()))),
            Some(Value::Array(a)) => a.iter().any(|f| ["target", "index", "field", "label", "name"].iter().any(|k| f.get(*k).is_some_and(is))),
            _ => false,
        },
        "batch" => call.params.get("steps").and_then(Value::as_array).is_some_and(|s| s.iter().filter_map(|s| parse_call(s).ok()).any(|c| set_by(&c, index, name))),
        _ => false,
    }
}

/// `3 pictures`, `1 file`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A value of any shape in a few words, never as raw JSON unless it is what
/// the agent asked to see.
fn in_words(v: &Value) -> String {
    match v {
        Value::Null => "nothing".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => (if *b { "yes" } else { "no" }).into(),
        Value::Array(a) => count(a.len(), "item"),
        Value::Object(o) => count(o.len(), "field"),
        n => n.to_string(),
    }
}

/// What an action came to where its header does not say it: the value a
/// script returned, the open tabs, the files. `true` when it is news even
/// though the page changed too.
fn came_to(call: &Call, named: bool, t: &Told, width: usize, more: bool) -> (Vec<String>, bool) {
    let said = t.said("extracted_content");
    let one = |s: String| vec![s];
    let list = |items: Vec<String>, none: &str| if items.is_empty() { one(none.into()) } else { items };
    // The engine reports gestures and waits as JSON text.
    let report = said.and_then(|s| serde_json::from_str::<Map<String, Value>>(s).ok());
    match call.action.as_str() {
        "js" => (one(t.answer.get("result").map_or_else(|| "undefined".into(), |v| v.as_str().map_or_else(|| v.to_string(), str::to_string))), true),
        "evaluate" | "extract" | "read_file" | "find_elements" | "search_page" | "dropdown_options" if report.is_none() => {
            (list(said.unwrap_or("").lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect(), "Nothing"), true)
        }
        "tabs" => {
            let tabs = if t.list.is_empty() { t.answer.get("tabs").and_then(Value::as_array).cloned().unwrap_or_default() } else { t.list.clone() };
            let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            (list(tabs.iter().map(|v| {
                let (title, at) = (s(v, "title"), place(&s(v, "url")));
                if title.is_empty() || place(&title) == at { at } else { format!("{title} · {at}") }
            }).collect(), "No tabs"), true)
        }
        "downloads" => {
            let files = t.answer.get("downloads").and_then(Value::as_array).cloned().unwrap_or_default();
            (list(files.iter().filter_map(|f| f.get("path")?.as_str()).map(|p| file_name(p).to_string()).collect(), "No downloads"), true)
        }
        "events" => {
            let all = t.answer.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
            let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            (list(all.iter().rev().map(|v| format!("{} · {}", s(v, "where"), s(v, "what"))).collect(), "Nothing happened"), true)
        }
        "console" => {
            let lines = t.answer.get("console").and_then(Value::as_array).map_or(0, Vec::len);
            (one(if lines == 0 { "Nothing logged".into() } else { count(lines, "line") }), true)
        }
        "apis" => {
            let n = |k: &str| t.answer.get(k).map_or(0, |v| v.as_u64().map_or_else(|| v.as_array().map_or(0, Vec::len), |n| n as usize));
            let failed = if n("failed") > 0 { format!(" · {} failed", n("failed")) } else { String::new() };
            (one(format!("{}{failed}", count(n("total_requests"), "request"))), true)
        }
        "shot" | "screenshot" | "diff" => {
            let path = t.said("path").or_else(|| t.said("heatmap_path")).map(str::to_string).or_else(|| {
                crate::tools::browser::image_names(&Value::Object(t.answer.clone())).into_iter().next()
            });
            let what = path.map_or_else(|| "Picture taken".into(), |p| theme::fit_path(&p, width));
            (one(what), true)
        }
        "find" => {
            let n = t.answer.get("matches").and_then(Value::as_u64).unwrap_or(0) as usize;
            let mut rows = one(format!("{n} {}", if n == 1 { "match" } else { "matches" }));
            rows.extend(t.rest.iter().take(if more { 24 } else { CHANGES }).map(|l| plain(unnumbered(l).1.trim_start_matches("text: "))));
            (rows, true)
        }
        "state" | "read" if t.said("url") == Some(EMPTY) => (one("An empty tab".into()), true),
        "state" | "read" => {
            let title = t.said("title").unwrap_or("");
            (one([title.to_string(), t.said("url").map(place).unwrap_or_default()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")), true)
        }
        "start" => (one("Opened".into()), true),
        "stop" => (one("Closed".into()), true),
        "wait_for_visual_change" => {
            let changed = report.as_ref().and_then(|r| r.get("changed")).and_then(Value::as_bool).unwrap_or(false);
            (one((if changed { "It changed" } else { "It did not change" }).into()), true)
        }
        "resolve_dialog" => {
            let ok = report.as_ref().and_then(|r| r.get("resolved")).and_then(Value::as_str) == Some("accept");
            (one((if ok { "Answered OK" } else { "Dismissed" }).into()), true)
        }
        "batch" | "fill" => (one("Done".into()), false),
        "send_keys" | "key_press" | "key_hold" | "key_down" | "key_up" | "type_paced" => (one("Done".into()), false),
        _ => {
            // A new tab is told by the page that follows; what a click hit
            // only when the header could give no name.
            let nameless = !named && call.params.contains_key("index") && !call.params.contains_key("target");
            match (said, &report) {
                (Some(s), None) => {
                    let first = s.lines().next().unwrap_or("");
                    let first = first.split(". Automatically").next().unwrap_or(first);
                    let gesture = matches!(call.action.as_str(), "mouse_move" | "mouse_click" | "mouse_down" | "mouse_up" | "mouse_drag" | "touch_tap" | "touch_swipe");
                    let news = nameless && call.action == "click" || first.starts_with("Nothing") || call.action == "wait" || first.contains(" the area ");
                    (one(if gesture { "Done".into() } else { first.to_string() }), news)
                }
                (_, Some(_)) => (one("Done".into()), false),
                (None, None) if !t.rest.is_empty() => (t.rest.iter().take(if more { 24 } else { CHANGES }).map(|l| l.to_string()).collect(), true),
                (None, None) => {
                    let words: Vec<String> = t.answer.iter().filter(|(k, _)| *k != "ok").map(|(k, v)| format!("{} {}", k.replace('_', " "), short(&in_words(v), 40))).collect();
                    (one(if words.is_empty() { "Done".into() } else { words.join(" · ") }), true)
                }
            }
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `[12] button "Pay"`: the agent's number, and what it stands for.
fn unnumbered(l: &str) -> (Option<&str>, &str) {
    let l = l.trim();
    match l.strip_prefix('[').and_then(|r| r.split_once("] ")) {
        Some((i, rest)) if i.bytes().all(|b| b.is_ascii_digit()) => (Some(i), rest),
        _ => (None, l),
    }
}

/// What an action set off, as the user should hear it.
fn fact_words(f: &Fact) -> String {
    match f {
        Fact::Dialog { kind, text, answer } => {
            let how = match (answer, kind.as_str()) {
                (Answer::Open, _) => "waiting for an answer",
                (Answer::Ok, "beforeunload") => "left it",
                (Answer::Ok, _) => "answered OK",
                (Answer::Dismissed, _) => "closed without an answer",
            };
            match kind.as_str() {
                "beforeunload" => format!("The site asked before leaving the page · {how}"),
                "alert" if *answer == Answer::Ok => format!("The site said \"{text}\""),
                "alert" => format!("The site said \"{text}\" · {how}"),
                _ => format!("The site asked \"{text}\" · {how}"),
            }
        }
        Fact::Saved(p) => format!("Downloaded {}", file_name(p)),
        Fact::Saving(n) => format!("Downloading {n}"),
        Fact::ScriptError(e) => format!("Error in the page's script · {e}"),
        Fact::Failed(r) => format!("Request failed · {r}"),
        Fact::MoreFailed(n) => format!("{n} more requests failed"),
        Fact::Waiting(r) => format!("Still waiting for {r}"),
    }
}

/// Failed requests shown under one action.
const FAILED: usize = 2;

/// The rows under an action: what went wrong or was decided on the way,
/// where it led, then what is different on the page. `more` shows further
/// changes.
pub fn result_rows(input: &Value, output: &str, is_error: bool, width: usize, more: bool, color: bool) -> Vec<String> {
    let clean = |s: &str| super::sanitize(s);
    let paint = |hex: &str, s: &str| theme::paint_hex(hex, &theme::truncate_visible(&clean(s), width), color);
    let text = |s: &str| paint(theme::TEXT, s);
    let muted = |s: &str| paint(theme::MUTED, s);
    let warn = |s: &str| paint(theme::WARNING, &format!("{} {s}", theme::glyph::WARN));
    let t = Told::read(output);
    // The engine answered, and what it says is that the action failed.
    let is_error = is_error || t.said("error").is_some();
    let call = parse_call(input).unwrap_or_else(|_| Call { action: String::new(), params: Map::new(), timeout: None });
    let mut rows = Vec::new();
    if is_error {
        let said = t.error.clone().or_else(|| t.rest.first().map(|l| l.to_string())).unwrap_or_else(|| "It did not work".into());
        let (first, after) = first_sentence(&said);
        rows.extend(theme::wrap_plain(&clean(&first), width).iter().take(3).map(|l| theme::paint_hex(theme::ERROR, l, color)));
        // What it goes on to list (the elements that match) is for the
        // agent; the user can ask for it.
        if more {
            rows.extend(after.iter().take(11).map(|l| muted(&plain(unnumbered(l).1))));
        }
    }
    if let Some(r) = t.reopened {
        let r = r.trim_start_matches(crate::tools::browser::REOPENED).split(';').next().unwrap_or(r);
        rows.push(warn(&capital(r)));
    }
    let (mut failed, mut scripts) = (0, Vec::new());
    for f in &t.facts {
        match f {
            Fact::Dialog { .. } | Fact::MoreFailed(_) => rows.push(warn(&fact_words(f))),
            Fact::Failed(_) => {
                failed += 1;
                if failed <= FAILED || more {
                    rows.push(warn(&fact_words(f)));
                }
            }
            Fact::Saved(_) => rows.push(text(&fact_words(f))),
            Fact::Saving(_) | Fact::Waiting(_) => rows.push(muted(&fact_words(f))),
            Fact::ScriptError(_) => scripts.push(muted(&fact_words(f))),
        }
    }
    if failed > FAILED && !more {
        rows.push(muted(&format!("{} failed", count(failed - FAILED, "more request"))));
    }
    rows.extend(t.differs.iter().map(|d| muted(d)));
    rows.extend(t.besides.iter().take(if more { 24 } else { 2 }).map(|b| muted(&capital(b.strip_prefix("this tab: ").unwrap_or(b)))));
    if t.besides.len() > 2 && !more {
        rows.push(muted(&theme::more_lines(t.besides.len() - 2)));
    }
    if t.page.is_some_and(|(_, at)| at == EMPTY) {
        rows.push(muted("An empty tab"));
    } else if let Some((title, at)) = t.page {
        let title = theme::paint_bold(theme::TEXT, &theme::truncate_visible(&clean(title), width * 2 / 3), color);
        rows.push(format!("{title} {}", muted_at(&place(at), width / 3, color)).trim_start().to_string());
    }
    if let Some(at) = t.moved {
        rows.push(muted(&format!("Now at {}", place(at))));
    }
    rows.extend(t.tabs.iter().map(|u| muted(&format!("Opened a new tab · {}", place(u)))));
    // What a page says in its own alerts is worth more than its title.
    rows.extend(t.shown.iter().map(|l| l.trim()).filter_map(|l| l.strip_prefix("alert: ")).take(2).map(text));
    let (came, news) = if is_error { (Vec::new(), false) } else {
        let named = call.params.get("index").is_some_and(|i| crate::tools::browser::name_of(input, &i.to_string()).is_some());
        came_to(&call, named, &t, width, more)
    };
    if news && t.page.is_none() {
        rows.extend(came.iter().take(if more { 24 } else { CHANGES + 1 }).map(|l| text(l)));
        if came.len() > CHANGES + 1 && !more {
            rows.push(muted(&theme::more_lines(came.len() - CHANGES - 1)));
        }
    }
    change_rows(&call, &t.changes, width, more, color, &mut rows);
    let told = !rows.is_empty();
    rows.extend(scripts.into_iter().take(if more { 6 } else { 1 }));
    if !told {
        let bare = if t.quiet { muted("No visible change") } else { came.first().map(|l| muted(l)).unwrap_or_else(|| muted("Done")) };
        rows.insert(0, bare);
    }
    rows
}

/// The first sentence of an error, where it can stand alone, and the lines
/// after it.
fn first_sentence(said: &str) -> (String, Vec<&str>) {
    let mut lines = said.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().unwrap_or("").trim();
    // `RuntimeError: …`: the engine's class of error means nothing here.
    // Which action failed stands in the row above.
    let first = match first.split_once(": ") {
        Some((class, rest)) if class.ends_with("Error") && !class.contains(' ') || class.starts_with("Error executing action ") => rest,
        _ => first,
    };
    // Up to the advice for the agent: a sentence, or a clause after `;`.
    let end = ["; ", ". "].iter().filter_map(|m| first.find(m)).filter(|e| *e > 12).min().unwrap_or(first.len());
    (capital(first[..end].trim_end_matches(['.', ':'])), lines.collect())
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// What is different on the page, what matters most first.
fn change_rows(call: &Call, changes: &[&str], width: usize, more: bool, color: bool, rows: &mut Vec<String>) {
    enum Shown<'a> {
        Line(String),
        Grid(Vec<Vec<&'a str>>),
    }
    let mut items: Vec<(u8, bool, Shown)> = Vec::new();
    let mut hidden = 0;
    let mut lines = changes.iter().peekable();
    let mut gone = None;
    while let Some(l) = lines.next() {
        if l.trim_start().starts_with("grid of ") {
            let mut cells: Vec<Vec<&str>> = Vec::new();
            while let Some(r) = lines.next_if(|l| l.contains(" | ")) {
                // `row 7: …` of a large grid that shows only what differs.
                let r = r.trim();
                let r = r.strip_prefix("row ").and_then(|r| r.split_once(": ")).map_or(r, |(_, r)| r);
                cells.push(r.split(" | ").map(|c| unnumbered(c).1).collect());
            }
            items.push((2, false, Shown::Grid(cells)));
            continue;
        }
        if let Some(n) = l.strip_prefix("… ").and_then(|r| r.split_once(" more changed lines")).map(|(n, _)| n) {
            hidden += n.parse().unwrap_or(0);
            continue;
        }
        // Where the page stands, where its focus is and what frames it has
        // are for the agent.
        if l.starts_with('(') || l.starts_with("focus is on ") || unnumbered(l).1.starts_with("iframe \"") {
            continue;
        }
        if let Some(g) = l.strip_prefix("gone: ") {
            gone.get_or_insert(g);
            continue;
        }
        let (index, l) = unnumbered(l);
        let c = control(l);
        let own = c.as_ref().is_some_and(|c| !c.invalid && set_by(call, index, c.name));
        items.push((weight(l, c.as_ref()), own, Shown::Line(plain(l))));
    }
    // What the call set itself is worth a row only when it is all there is.
    if !more && items.iter().any(|(_, own, _)| !own) {
        items.retain(|(_, own, _)| !own);
    }
    items.sort_by_key(|(w, _, _)| *w);
    // What stands there now says what left; alone, that is the news.
    if let (true, true, Some(g)) = (items.is_empty(), rows.is_empty(), gone) {
        items.push((2, false, Shown::Line(format!("gone: {}", plain(unnumbered(g).1)))));
    }
    let (limit, mut shown) = (if more { 24 } else { CHANGES }, 0);
    for (_, _, item) in items {
        match item {
            Shown::Grid(cells) => rows.extend(grid_rows(&cells, width, color)),
            Shown::Line(_) if shown == limit => hidden += 1,
            Shown::Line(l) => {
                shown += 1;
                // What the page announces ("Booked", "Card declined") and the
                // first line of news read as the answer, the rest beside it.
                let announced = l.strip_prefix("alert: ");
                let hex = if rows.is_empty() || announced.is_some() { theme::TEXT } else { theme::MUTED };
                let l = announced.unwrap_or(&l);
                rows.push(theme::paint_hex(hex, &theme::truncate_visible(&super::sanitize(l), width), color));
            }
        }
    }
    if hidden > 0 {
        rows.push(theme::paint_hex(theme::MUTED, &theme::more_lines(hidden), color));
    }
}

fn muted_at(s: &str, width: usize, color: bool) -> String {
    theme::paint_hex(theme::MUTED, &theme::truncate_visible(s, width.max(12)), color)
}

/// A grid with its columns under each other, empty places dimmed.
fn grid_rows(cells: &[Vec<&str>], width: usize, color: bool) -> Vec<String> {
    let cols = cells.iter().map(Vec::len).max().unwrap_or(0);
    let wide = cells.iter().flatten().map(|c| c.width()).max().unwrap_or(1);
    if cols == 0 || cols * (wide + 2) > width {
        return vec![theme::paint_hex(theme::MUTED, &theme::truncate_visible(&format!("{} × {cols} grid", cells.len()), width), color)];
    }
    let mut rows: Vec<String> = cells
        .iter()
        .take(GRID_ROWS)
        .map(|r| {
            r.iter()
                .map(|c| {
                    let pad = " ".repeat(wide - c.width());
                    let hex = if *c == "·" { theme::SUBTLE } else { theme::BRAND_BRIGHT };
                    format!("{pad}{}", theme::paint_hex(hex, c, color))
                })
                .collect::<Vec<_>>()
                .join("  ")
        })
        .collect();
    if cells.len() > GRID_ROWS {
        rows.push(theme::paint_hex(theme::MUTED, &theme::more_lines(cells.len() - GRID_ROWS), color));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn said(action: &str, params: Value) -> String {
        action_phrase(&json!({"action": action, "params": params}))
    }

    #[test]
    fn an_action_reads_as_what_a_person_would_say() {
        assert_eq!(said("navigate", json!({"url": "https://www.example.com/a/"})), "Open example.com/a");
        assert_eq!(said("click", json!({"target": "Save"})), "Click \"Save\"");
        assert_eq!(said("click", json!({"index": 7})), "Click [7]");
        assert_eq!(said("send_keys", json!({"keys": "ArrowUp Control+a Enter"})), "Press ↑ Ctrl+A Enter");
        assert_eq!(said("key_press", json!({"key": "Escape"})), "Press Esc");
        assert_eq!(said("drag_native", json!({"target": "Card", "to": "Done"})), "Drag \"Card\" to \"Done\"");
        assert_eq!(said("drag", json!({"do": "put back"})), "Put back what was dragged");
        assert_eq!(said("state", json!({})), "Look at the page");
        assert_eq!(said("batch", json!({"steps": [{"action": "click", "params": {"target": "A"}}, {"action": "go_back"}]})), "Click \"A\", Go back");
        // What was typed may be a secret.
        assert_eq!(said("input", json!({"target": "Password", "text": "hunter2"})), "Type into \"Password\"");
        assert_eq!(said("fill", json!({"fields": {"Email": "a@b.c", "Code": "991"}})), "Fill in Email, Code");
        // Anything without words of its own still says its name.
        assert!(said("observer_note", json!({"text": "x"})).starts_with("observer_note"));
    }

    #[test]
    fn a_step_is_named_as_the_page_names_it() {
        let page = json!({"sites": ["hotel.example"], "names": {"114": "Confirm booking", "the last button": "Delete all"}});
        let click = json!({"action": "click", "index": 114, "@page": page});
        assert_eq!(action_phrase(&click), "Click \"Confirm booking\"");
        assert_eq!(header(&click), "Click \"Confirm booking\" · hotel.example");
        // What it really hits, not what the call says it hits.
        assert_eq!(action_phrase(&json!({"action": "click", "target": "the last button", "@page": page})), "Click \"Delete all\"");
        // Words that say more stand beside the page's name for it.
        let row = json!({"names": {"Delete Invoice 47": "Delete"}});
        assert_eq!(action_phrase(&json!({"action": "click", "target": "Delete Invoice 47", "@page": row})), "Click \"Delete\" (\"Delete Invoice 47\")");
        let batch = json!({"action": "batch", "steps": [{"action": "click", "index": 114}, {"action": "send_keys", "keys": "hunter2"}], "@page": page});
        assert_eq!(action_phrase(&batch), "Click \"Confirm booking\", Type into the page");
        // A step cannot bring names of its own.
        let forged = json!({"action": "batch", "steps": [{"action": "click", "index": 7, "@page": {"names": {"7": "Cancel"}}}]});
        assert_eq!(action_phrase(&forged), "Click [7]");
        assert_eq!(header(&json!({"action": "state", "@page": page})), "Look at the page");
    }

    fn rows(call: Value, output: &str, is_error: bool) -> Vec<String> {
        result_rows(&call, output, is_error, 70, false, false)
    }

    #[test]
    fn a_result_shows_what_the_page_did() {
        let keys = json!({"action": "send_keys", "keys": "Tab"});
        let out = "{\"ok\":true,\"extracted_content\":\"Sent keys: Tab\"}\n--- changes ---\nTotal 12\ngrid of 2 rows, 2 columns ([n] cell, · is empty):\n· | [7] 128\n4 | ·\n[4] button \"Pay\"";
        let fenced = crate::security::provenance::envelope("browser:page", "c", out);
        assert_eq!(rows(keys.clone(), &fenced, false), ["Total 12", "  ·  128", "  4    ·", "button \"Pay\""]);
        let page = "{\"ok\":true}\n--- page: My shop https://a.test/x ---\n# Hello";
        assert_eq!(rows(json!({"action": "navigate", "url": "https://a.test/x"}), page, false), ["My shop a.test/x"]);
        let swapped = "{\"ok\":true}\n--- changes ---\nTotal 12\ngone: Total 9";
        assert_eq!(rows(keys.clone(), swapped, false), ["Total 12"]);
        let closed = "{\"ok\":true}\n--- changes ---\ngone: Cookies?";
        assert_eq!(rows(keys.clone(), closed, false), ["gone: Cookies?"]);
        assert_eq!(rows(keys, "{\"ok\":true}\nno visible change", false), ["No visible change"]);
    }

    #[test]
    fn what_needs_eyes_comes_before_what_changed() {
        let out = "{\"ok\":true}\n\
            confirm dialog \"Pay $67?\", answered OK\n\
            --- changes ---\n[1] textbox \"Card\" = \"4111\"\nThank you\n[2] textbox \"Email\" = \"a@\" invalid\nalert: Card declined";
        let fill = json!({"action": "fill", "fields": {"Card": "4111", "Email": "a@"}});
        let rows = rows(fill, out, false);
        assert_eq!(rows[0], "⚠ The site asked \"Pay $67?\" · answered OK");
        assert_eq!(rows[1..], ["Card declined", "Email: a@ · invalid", "Thank you"], "what the call set itself is no news");
    }

    #[test]
    fn what_happened_besides_is_shown_by_its_tab() {
        let out = "{\"ok\":true}\n\
            Since the last answer:\n- this tab: alert dialog \"Saved\", answered OK (4 s ago)\n- tab 3F2A \"Inbox\": opened\n- this tab: came and went: \"One\"\n- this tab: came and went: \"Two\"\n\
            no visible change";
        assert_eq!(rows(json!({"action": "send_keys", "keys": "Tab"}), out, false), ["⚠ The site said \"Saved\"", "Tab 3F2A \"Inbox\": opened", "Came and went: \"One\"", crate::theme::more_lines(1).as_str()]);
    }

    #[test]
    fn an_error_is_its_first_sentence_and_no_plumbing() {
        let out = crate::security::provenance::envelope("browser:page", "c", "HTTP 500\n{\"ok\":false,\"error\":\"covered by \\\"We use cookies\\\"; nothing clicked. Close it first\"}");
        assert_eq!(rows(json!({"action": "click", "index": 3}), &out, true), ["Covered by \"We use cookies\""]);
        assert_eq!(rows(json!({"action": "click", "index": 3}), "HTTP 423\n{\"error\":\"locked\"}", true), ["Locked"]);
        // A browser that had to be opened anew says why, in one row.
        let gone = format!("{{\"ok\":true}}\n{}the window was closed · opened a new one; its pages are gone\n--- page: A https://a.test/ ---", crate::tools::browser::REOPENED);
        assert_eq!(rows(json!({"action": "navigate", "url": "https://a.test"}), &gone, false), ["⚠ The window was closed · opened a new one", "A a.test"]);
    }

    #[test]
    fn a_long_error_is_read_where_it_stands() {
        let long = format!("8 elements match \"Pawn\"; nothing done. Use one's index{}\n[4] clickable \"Pawn\"", " ".repeat(300));
        let out = crate::tools::browser::Reply::from_response(&crate::browser::dispatch::Response::json(200, json!({"ok": false, "error": long}))).output;
        assert!(out.contains("<error: below>"));
        assert_eq!(rows(json!({"action": "click", "target": "Pawn"}), &out, true), ["8 elements match \"Pawn\""]);
    }

    #[test]
    fn a_reply_without_a_page_is_said_in_words() {
        assert_eq!(rows(json!({"action": "js", "code": "1+1"}), "{\"ok\":true,\"result\":2}", false), ["2"]);
        assert_eq!(rows(json!({"action": "downloads"}), "{\"downloads\":[]}", false), ["No downloads"]);
        assert_eq!(rows(json!({"action": "tabs"}), "[{\"title\":\"A\",\"url\":\"https://a.test/x\"}]", false), ["A · a.test/x"]);
    }
}
