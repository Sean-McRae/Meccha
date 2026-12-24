//! The browser task benchmark: small local tasks driven through the
//! `Browser` tool exactly as an agent drives it, with success decided by
//! what the page reports to the server, never by what the tool claims.
//!
//! No model is involved. A task (tests/fixtures/browser_tasks/*/tasks.json)
//! is a list of intents ("click Save", "type into Email", "see the total")
//! and one fixed policy turns them into calls the way a careful agent would:
//! it acts on the `[index]` it has already been shown, calls `state` when
//! what it knows is out of date or does not hold the target, scrolls when
//! the target is not there, and checks an outcome it cares about in the
//! reply before spending a call on looking. The policy knows nothing about
//! the page beyond the replies it has read, and it is the same for every
//! version of the tool, so the difference between two versions is what the
//! replies told it.
//!
//! `BROWSER_TASKS_STYLE=direct` drives the same intents by description
//! (`click{target}`, `fill{fields}`) instead of by index.
//!
//! ```text
//! BROWSER_TASKS=tuning cargo test --test browser_tasks -- --ignored --nocapture
//! ```
//! Env: BROWSER_TASKS (tuning|heldout), BROWSER_TASKS_ONLY (ids, comma
//! separated), BROWSER_TASKS_LOG (transcript file), BROWSER_TASKS_REPEAT.

use meccha::browser::{Browser, DaemonState, LaunchConfig};
use meccha::tools::browser::{Client, Hub};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Most calls one task may take before the agent is counted as lost.
const MAX_CALLS: usize = 30;

fn tasks_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser_tasks")
}

// ---------------------------------------------------------------------------
// The fixture server

#[derive(Default)]
struct Reports(Mutex<HashMap<String, Vec<String>>>);

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap_or(b'?');
                out.push(hex);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Static files of the task set, plus:
/// - `/report?task=T&v=V`: a page says what happened;
/// - `/slow?ms=N&body=B`: a JSON answer after N ms;
/// - `/fail?code=N&body=B`: an error answer.
///
/// Any Host is served, so `localhost` is a second origin to `127.0.0.1`.
async fn serve(root: PathBuf, reports: Arc<Reports>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let (root, reports) = (root.clone(), reports.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16384];
                let mut got = Vec::new();
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                    if got.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&got).to_string();
                let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let q: HashMap<String, String> =
                    query.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (unescape(k), unescape(v))).collect();
                let arg = |k: &str| q.get(k).cloned().unwrap_or_default();
                let (status, ctype, body) = match path {
                    "/report" => {
                        reports.0.lock().unwrap().entry(arg("task")).or_default().push(arg("v"));
                        ("200 OK".to_string(), "text/plain", b"ok".to_vec())
                    }
                    "/slow" => {
                        tokio::time::sleep(Duration::from_millis(arg("ms").parse().unwrap_or(0))).await;
                        ("200 OK".to_string(), "application/json", arg("body").into_bytes())
                    }
                    "/fail" => (format!("{} Error", arg("code")), "application/json", arg("body").into_bytes()),
                    p => {
                        let file = root.join(p.trim_start_matches('/'));
                        if !p.contains("..") && file.is_file() {
                            let ctype = match file.extension().and_then(|e| e.to_str()) {
                                Some("html") => "text/html; charset=utf-8",
                                Some("js") => "text/javascript; charset=utf-8",
                                Some("css") => "text/css",
                                Some("png") => "image/png",
                                Some("json") => "application/json",
                                _ => "application/octet-stream",
                            };
                            ("200 OK".to_string(), ctype, std::fs::read(&file).unwrap_or_default())
                        } else {
                            ("404 Not Found".to_string(), "text/plain", b"nope".to_vec())
                        }
                    }
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    port
}

// ---------------------------------------------------------------------------
// The scripted agent

fn tokens(s: &str) -> usize {
    s.len().div_ceil(4)
}

#[derive(Default, Clone, Debug)]
struct Cost {
    calls: usize,
    ms: f64,
    /// Tokens of calls and replies (each once).
    tokens: usize,
    /// Tokens the model reads over the whole task: every turn re-reads
    /// everything before it.
    reread: usize,
}

struct Agent {
    hub: Arc<Hub>,
    client: Client,
    direct: bool,
    log: String,
    cost: Cost,
    /// Everything the agent has been shown since the page last changed
    /// under it, newest last.
    view: String,
    /// Whether `view` still describes the page.
    fresh: bool,
    /// Every reply of the task, for "was it told".
    told: String,
    task: String,
    /// The text to search the page for when the target is not in view.
    hint: Option<String>,
}

type Lost = String;

/// An element line of the DOM text: its `[index]` and everything said about
/// it (its own line and the text lines under it).
struct Line<'a> {
    index: u64,
    tag: String,
    head: &'a str,
    text: String,
    before: String,
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A reply as a reader takes it in: a short page is one JSON string, with
/// its line breaks escaped.
fn readable(out: &str) -> String {
    let short = |l: &str| serde_json::from_str::<Value>(l).ok()?.get("dom")?.as_str().filter(|d| d.contains('\n')).map(str::to_string);
    match out.lines().next().and_then(short) {
        Some(dom) => format!("{out}\n{dom}"),
        None => out.to_string(),
    }
}

/// The element lines of a view. An element's text is what is nested under
/// it; `before` is the closest plain text above it (a field's label).
fn lines(view: &str) -> Vec<Line<'_>> {
    let re = regex::Regex::new(r"^\s*(?:\|[^|]*\|)?\*?\[(\d+)\]\s?<?([A-Za-z0-9_-]*)").unwrap();
    let depth = |l: &str| l.len() - l.trim_start_matches('\t').len();
    let all: Vec<&str> = view.lines().collect();
    let mut out = Vec::new();
    let mut plain = String::new();
    for (i, l) in all.iter().enumerate() {
        let Some(c) = re.captures(l) else {
            let t = l.trim();
            if !t.is_empty() && !t.starts_with('<') {
                plain = t.to_string();
            }
            continue;
        };
        let d = depth(l);
        let mut text = String::new();
        for n in &all[i + 1..] {
            if n.trim().is_empty() || depth(n) <= d {
                break;
            }
            text.push_str(n.trim());
            text.push(' ');
        }
        out.push(Line { index: c[1].parse().unwrap(), tag: c[2].to_lowercase(), head: l, text, before: plain.clone() });
    }
    out
}

/// The index an agent would pick for `label` among `want` tags: an exact
/// name first, then a name containing it, then (for fields) the label just
/// above the field. The newest line wins a tie only when it is the same
/// element.
fn pick(view: &str, label: &str, field: bool) -> Option<u64> {
    let want = squash(label);
    let ls = lines(view);
    let names = |l: &Line| -> Vec<String> {
        let mut v = vec![squash(&l.text)];
        // Attributes follow each other with one space (`id=x placeholder=Your
        // name`): a value runs to the next ` word=`, which the regex crate
        // cannot look ahead to, so split there first.
        let start = regex::Regex::new(r#"(?:^|\s)([a-zA-Z_-]+)="#).unwrap();
        let at: Vec<(usize, usize, &str)> =
            start.captures_iter(l.head).map(|c| (c.get(0).unwrap().start(), c.get(0).unwrap().end(), c.get(1).unwrap().as_str())).collect();
        for (i, (_, from, key)) in at.iter().enumerate() {
            if ["aria-label", "placeholder", "title", "alt", "value", "ax_name", "name", "id"].contains(key) {
                let to = at.get(i + 1).map_or(l.head.len(), |n| n.0);
                let value = l.head[*from..to].split('>').next().unwrap_or("").trim_end_matches('/');
                v.push(squash(value.trim().trim_matches('"')));
            }
        }
        // `[12] button "Save"`: a quoted name after the role.
        let quoted = regex::Regex::new(r#"\]\s*<?[A-Za-z0-9_-]+\s+"([^"]*)""#).unwrap();
        v.extend(quoted.captures_iter(l.head).map(|c| squash(&c[1])));
        if let Some((_, rest)) = l.head.split_once('>') {
            v.push(squash(rest));
        }
        v
    };
    let is_field = |l: &Line| {
        ["input", "textarea", "select"].contains(&l.tag.as_str())
            || ["contenteditable", "role=combobox", "role=textbox", "textbox", "combobox", "searchbox"].iter().any(|m| l.head.contains(m))
            // `[6] select "Country"`: roles as words, after the number.
            || ["select", "spinbutton", "slider", "file", "date", "time", "datetime-local", "month", "week", "password", "listbox", "checkbox", "radio", "switch"]
                .contains(&l.tag.as_str())
    };
    let fit: Vec<&Line> = ls.iter().filter(|l| !field || is_field(l)).collect();
    fit.iter()
        .rev()
        .find(|l| names(l).iter().any(|n| *n == want))
        .or_else(|| field.then(|| fit.iter().rev().find(|l| squash(&l.before).trim_end_matches([':', '*', ' ']) == want)).flatten())
        .or_else(|| fit.iter().rev().find(|l| names(l).iter().any(|n| n.contains(&want))))
        .or_else(|| field.then(|| fit.iter().rev().find(|l| squash(&l.before).contains(&want))).flatten())
        .map(|l| l.index)
}

impl Agent {
    async fn call(&mut self, input: Value) -> (String, bool, Option<meccha::provider::Block>) {
        let t0 = Instant::now();
        let reply = self.hub.call(&self.client, &input).await;
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let failed = reply.is_error;
        let out = reply.into_outcome();
        let sent = input.to_string();
        let image = match &out.image {
            Some(meccha::provider::Block::Image { width, height, .. }) => (*width as usize * *height as usize) / 750,
            _ => 0,
        };
        let new = tokens(&sent) + tokens(&out.output) + image;
        self.cost.calls += 1;
        self.cost.ms += ms;
        self.cost.reread += self.cost.tokens;
        self.cost.tokens += new;
        self.log.push_str(&format!("  > {sent}\n  < [{ms:.0} ms, {new} tok{}] {}\n", if failed { ", ERROR" } else { "" }, out.output.replace('\n', "\n    ")));
        // `no_change_since_last_action` compares two result texts; it is not
        // a statement about the page.
        self.told.push_str(&out.output.replace("no_change_since_last_action", ""));
        self.told.push('\n');
        (out.output, failed, out.image)
    }

    async fn look(&mut self) {
        let (out, _, _) = self.call(json!({"action": "state"})).await;
        self.view = readable(&out);
        self.fresh = true;
    }

    fn spent(&self) -> Result<(), Lost> {
        if self.cost.calls >= MAX_CALLS {
            return Err(format!("gave up after {MAX_CALLS} calls"));
        }
        Ok(())
    }

    /// What an agent tries when the thing is not in front of it: wait once,
    /// jump to it by its text, then scroll on.
    async fn seek(&mut self, turn: usize, hint: &str) {
        match turn {
            0 => {}
            1 => drop(self.call(json!({"action": "wait", "params": {"seconds": 1}})).await),
            2 => {
                let (out, _, _) = self.call(json!({"action": "find_text", "params": {"text": hint}})).await;
                self.view.push_str(&out.replace(hint, ""));
            }
            _ => drop(self.call(json!({"action": "scroll", "params": {"down": true, "pages": 1}})).await),
        }
    }

    /// The index of `label`, looking (and scrolling) as needed.
    async fn find(&mut self, label: &str, field: bool) -> Result<u64, Lost> {
        // "Click Departure" may mean the field labelled so.
        let pick = |view: &str, label: &str, field: bool| pick(view, label, field).or_else(|| pick(view, label, true));
        if self.fresh {
            if let Some(i) = pick(&self.view, label, field) {
                return Ok(i);
            }
        }
        for turn in 0..6 {
            self.spent()?;
            let hint = self.hint.clone().unwrap_or_else(|| label.to_string());
            self.seek(turn, &hint).await;
            self.look().await;
            if let Some(i) = pick(&self.view, label, field) {
                return Ok(i);
            }
        }
        Err(format!("never found {label:?}"))
    }

    /// Take in an action's reply: what it says about the page is seen; if it
    /// says nothing about the page, the view is out of date.
    fn after(&mut self, out: &str, moves_page: bool) {
        let shows = lines(out).len() + usize::from(out.contains("--- "));
        if shows > 0 {
            self.view.push('\n');
            self.view.push_str(out);
        }
        // A reply that describes the outcome keeps the view current.
        let described = shows > 0 || out.contains("\"page\"") || out.contains("no visible change") || out.contains("nothing changed");
        if moves_page && !described {
            self.fresh = false;
        }
    }

    fn seen(&self, text: &str) -> bool {
        squash(&self.view).contains(&squash(text))
    }

    /// Whether the agent has `text` in front of it, looking if it does not.
    async fn see(&mut self, text: &str) -> Result<bool, Lost> {
        if self.fresh && self.seen(text) {
            return Ok(true);
        }
        for turn in 0..5 {
            self.spent()?;
            self.seek(turn, text).await;
            self.look().await;
            if self.seen(text) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// One attempt at an acting intent: `(reply, failed)`.
    async fn act(&mut self, step: &Value) -> Result<(String, bool), Lost> {
        let s = |k: &str| step.get(k).and_then(Value::as_str);
        let by = |i: u64| json!({"index": i});
        self.spent()?;
        if self.direct {
            if let Some(r) = self.act_direct(step).await? {
                return Ok(r);
            }
        }
        let (input, moves) = if let Some(l) = s("click") {
            (json!({"action": "click", "params": by(self.find(l, false).await?)}), true)
        } else if let Some(l) = s("type") {
            let i = self.find(l, true).await?;
            (json!({"action": "input", "params": {"index": i, "text": s("text").unwrap_or("")}}), step.get("expect").is_some())
        } else if let Some(l) = s("select") {
            let i = self.find(l, true).await?;
            (json!({"action": "select_dropdown", "params": {"index": i, "text": s("option").unwrap_or("")}}), step.get("expect").is_some())
        } else if let Some(l) = s("upload") {
            let i = self.find(l, true).await?;
            let path = tasks_dir().join("upload.txt").display().to_string();
            (json!({"action": "upload_file", "params": {"index": i, "path": path}}), true)
        } else if let Some(l) = s("hover") {
            let i = self.find(l, false).await?;
            (json!({"action": "mouse_move", "params": {"index": i}}), true)
        } else if let Some(k) = s("press") {
            (json!({"action": "key_press", "params": {"key": k}}), true)
        } else if let Some(t) = s("keys") {
            (json!({"action": "type_paced", "params": {"text": t, "cps": 30}}), true)
        } else if let Some(d) = step.get("drag").and_then(Value::as_array) {
            let a = self.find(d[0].as_str().unwrap(), false).await?;
            let b = self.find(d[1].as_str().unwrap(), false).await?;
            let verb = if step.get("native") == Some(&json!(true)) { "drag_native" } else { "mouse_drag" };
            (json!({"action": verb, "params": {"index1": a, "index2": b}}), true)
        } else if let Some(p) = s("point") {
            let (x, y) = self.point(p).await?;
            (json!({"action": "mouse_click", "params": {"x": x, "y": y}}), true)
        } else {
            return Err(format!("unknown intent {step}"));
        };
        let (out, failed, _) = self.call(input).await;
        self.after(&out, moves);
        Ok((out, failed))
    }

    /// The same intents by description, for a tool that takes one.
    async fn act_direct(&mut self, step: &Value) -> Result<Option<(String, bool)>, Lost> {
        let s = |k: &str| step.get(k).and_then(Value::as_str);
        let (input, moves) = if let Some(l) = s("click") {
            (json!({"action": "click", "params": {"target": l}}), true)
        } else if let Some(l) = s("type") {
            (json!({"action": "input", "params": {"target": l, "text": s("text").unwrap_or("")}}), step.get("expect").is_some())
        } else if let Some(l) = s("select") {
            (json!({"action": "select_dropdown", "params": {"target": l, "text": s("option").unwrap_or("")}}), step.get("expect").is_some())
        } else if let Some(l) = s("upload") {
            let path = tasks_dir().join("upload.txt").display().to_string();
            (json!({"action": "upload_file", "params": {"target": l, "path": path}}), true)
        } else if let Some(l) = s("hover") {
            (json!({"action": "mouse_move", "params": {"target": l}}), true)
        } else if let Some(d) = step.get("drag") {
            let verb = if step.get("native") == Some(&json!(true)) { "drag_native" } else { "mouse_drag" };
            (json!({"action": verb, "params": {"target": d[0], "to": d[1]}}), true)
        } else {
            return Ok(None);
        };
        let (out, failed, _) = self.call(input).await;
        self.after(&out, moves);
        // Not found by that description: look, and act by index.
        if failed && !out.contains("cover") {
            self.fresh = false;
            return Ok(None);
        }
        Ok(Some((out, failed)))
    }

    /// Where a pure-colour marker is on the screenshot the model is shown,
    /// in that picture's own pixels (what a vision model answers with).
    async fn point(&mut self, colour: &str) -> Result<(i64, i64), Lost> {
        let want: Vec<u8> = (0..3).map(|i| u8::from_str_radix(&colour[1 + 2 * i..3 + 2 * i], 16).unwrap()).collect();
        for turn in 0..4 {
            self.spent()?;
            if turn > 0 {
                self.call(json!({"action": "wait", "params": {"seconds": 1}})).await;
            }
            let (_, _, image) = self.call(json!({"action": "shot"})).await;
            let Some(meccha::provider::Block::Image { data, .. }) = image else { continue };
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
            let img = image::load_from_memory(&bytes).unwrap().to_rgb8();
            let (mut n, mut sx, mut sy) = (0u64, 0u64, 0u64);
            for (x, y, p) in img.enumerate_pixels() {
                if p.0.iter().zip(&want).all(|(a, b)| a.abs_diff(*b) < 40) {
                    n += 1;
                    sx += x as u64;
                    sy += y as u64;
                }
            }
            if n > 20 {
                return Ok(((sx / n) as i64, (sy / n) as i64));
            }
        }
        Err(format!("never saw {colour} on the screen"))
    }

    fn step<'a>(&'a mut self, step: &'a Value) -> futures_util::future::BoxFuture<'a, Result<(), Lost>> {
        Box::pin(async move {
            let s = |k: &str| step.get(k).and_then(Value::as_str);
            if let Some(text) = s("see") {
                return if self.see(text).await? { Ok(()) } else { Err(format!("never saw {text:?}")) };
            }
            if let Some(re) = s("told") {
                // The agent must have been told, in any reply, with no extra call.
                let re = regex::RegexBuilder::new(re).case_insensitive(true).build().unwrap();
                return if re.is_match(&self.told) { Ok(()) } else { Err(format!("was never told /{re}/")) };
            }
            if let Some(l) = s("try") {
                // One click whose outcome the agent then has to be told.
                self.act(&json!({"click": l})).await?;
                return Ok(());
            }
            if let Some(re) = s("cause") {
                // Why did that fail? In the replies already, or in the
                // console, or among the page's requests.
                let re = regex::RegexBuilder::new(re).case_insensitive(true).build().unwrap();
                for from in ["", "console", "apis"] {
                    if !from.is_empty() {
                        self.call(json!({"action": from})).await;
                    }
                    if re.is_match(&self.told) {
                        return Ok(());
                    }
                }
                return Err(format!("never learned /{re}/"));
            }
            if let Some(d) = s("dialog") {
                self.call(json!({"action": "resolve_dialog", "params": {"accept": d == "accept", "text": s("text")}})).await;
                self.fresh = false;
                return Ok(());
            }
            if let Some(w) = step.get("call") {
                let (out, _, _) = self.call(w.clone()).await;
                self.after(&out, true);
                return Ok(());
            }
            if s("tab").is_some() {
                // Back to a tab by its address.
                let (out, _, _) = self.call(json!({"action": "tabs"})).await;
                let want = s("tab").unwrap();
                let v: Value = serde_json::from_str(out.lines().next().unwrap_or("null")).unwrap_or(Value::Null);
                let list = v.get("tabs").or(Some(&v)).and_then(Value::as_array).cloned().unwrap_or_default();
                let hit = list.iter().find(|t| t.to_string().contains(want)).ok_or(format!("no tab {want}"))?;
                let id = ["tab_id", "id", "target_id"].iter().find_map(|k| hit.get(*k).and_then(Value::as_str)).unwrap_or("").to_string();
                let short: String = id.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
                let (out, _, _) = self.call(json!({"action": "switch", "params": {"tab_id": short}})).await;
                self.after(&out, true);
                return Ok(());
            }
            let expect = s("expect");
            self.hint = s("hint").map(str::to_string);
            for attempt in 0..3 {
                let can_recover = attempt == 0 && step.get("recover").is_some();
                let failed = match self.act(step).await {
                    Ok((_, failed)) => failed,
                    // Not on the page as it is: what is in the way may go.
                    Err(_) if can_recover => {
                        for r in step["recover"].as_array().unwrap() {
                            self.step(r).await?;
                        }
                        self.fresh = false;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let done = match expect {
                    Some(t) => self.see(t).await?,
                    None => !failed,
                };
                if done {
                    return Ok(());
                }
                if can_recover {
                    for r in step.get("recover").and_then(Value::as_array).into_iter().flatten() {
                        self.fresh = false;
                        self.step(r).await?;
                    }
                }
                self.fresh = false;
            }
            Err(format!("did not work: {step}"))
        })
    }

    async fn run(&mut self, base: &str, task: &Value) -> Result<(), Lost> {
        let url = format!("{base}/{}?task={}", task["page"].as_str().unwrap(), self.task);
        let (out, _, _) = self.call(json!({"action": "navigate", "params": {"url": url}})).await;
        self.view.clear();
        self.fresh = false;
        if lines(&out).len() + usize::from(out.contains("--- ")) > 0 {
            self.view = out;
            self.fresh = true;
        }
        for step in task["steps"].as_array().unwrap() {
            self.step(step).await?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The run

struct Row {
    id: String,
    ok: bool,
    why: String,
    cost: Cost,
}

async fn run_set(set: &str, direct: bool, only: &[String], log: &mut String) -> Option<Vec<Row>> {
    let chrome = match meccha::browser::find_chrome(None) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("SKIP: no Chrome available for browser tests: {e}");
            return None;
        }
    };
    let root = tasks_dir();
    let tasks: Vec<Value> = serde_json::from_slice(&std::fs::read(root.join(set).join("tasks.json")).unwrap()).unwrap();
    let reports = Arc::new(Reports::default());
    let port = serve(root.clone(), reports.clone()).await;
    let base = format!("http://127.0.0.1:{port}/{set}");
    let data = tempfile::tempdir().unwrap();
    let cfg = LaunchConfig {
        chrome_path: Some(chrome),
        headless: Some(true),
        data_dir: data.path().to_path_buf(),
        extensions: false,
        ..LaunchConfig::default()
    };
    let hub = Hub::new(DaemonState::new(Browser::new(cfg)));
    let client = Client::for_session("tasks");
    // What the tool costs before the first task.
    let def = meccha::tools::browser::tool_def();
    let help = hub.call(&client, &json!({"action": "help"})).await.output;
    eprintln!("definition {} tokens, help {} tokens", tokens(&format!("{}{}{}", def.name, def.description, def.input_schema)), tokens(&help));
    // The launch is not part of any task.
    hub.call(&client, &json!({"action": "viewport_size"})).await;
    let mut rows = Vec::new();
    for t in &tasks {
        let id = t["id"].as_str().unwrap().to_string();
        if !only.is_empty() && !only.contains(&id) {
            continue;
        }
        let mut a = Agent {
            hub: hub.clone(),
            client: client.clone(),
            direct,
            log: String::new(),
            cost: Cost::default(),
            view: String::new(),
            fresh: false,
            told: String::new(),
            task: id.clone(),
            hint: None,
        };
        let r = match tokio::time::timeout(Duration::from_secs(120), a.run(&base, t)).await {
            Ok(r) => r,
            Err(_) => Err("timed out after 120 s".into()),
        };
        // A page reports with a request of its own.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let got = reports.0.lock().unwrap().get(&id).cloned().unwrap_or_default();
        let want: Vec<String> = t["reports"].as_array().map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect()).unwrap_or_default();
        let mut why = r.err().unwrap_or_default();
        if why.is_empty() && got != want {
            why = format!("page reported {got:?}, wanted {want:?}");
        }
        log.push_str(&format!("=== {id}: {}\n{}\n", if why.is_empty() { "ok" } else { &why }, a.log));
        rows.push(Row { id, ok: why.is_empty(), why, cost: a.cost });
        // Close what the task opened, and leave the page.
        if let Some(inst) = hub.state().instance() {
            let keep = hub.tab_of(&client.id);
            for t in inst.registry().snapshot().into_iter().filter(|t| t.is_page()) {
                if Some(&t.target_id) != keep.as_ref() {
                    if let Ok(p) = inst.page(&t.target_id).await {
                        let _ = p.close().await;
                    }
                }
            }
        }
        hub.call(&client, &json!({"action": "dialog_mode", "params": {"mode": "auto"}})).await;
        hub.call(&client, &json!({"action": "navigate", "params": {"url": "about:blank"}})).await;
    }
    hub.call(&client, &json!({"action": "stop"})).await;
    Some(rows)
}

fn table(set: &str, rows: &[Row], quiet: bool) -> String {
    let mut out = format!("\n{set}\n{:<22} {:>4} {:>6} {:>8} {:>8} {:>9}\n", "task", "ok", "calls", "ms", "tokens", "re-read");
    for r in rows {
        if !quiet {
            out.push_str(&format!(
                "{:<22} {:>4} {:>6} {:>8.0} {:>8} {:>9}  {}\n",
                r.id,
                if r.ok { "yes" } else { "NO" },
                r.cost.calls,
                r.cost.ms,
                r.cost.tokens,
                r.cost.reread,
                r.why
            ));
        }
    }
    let n = rows.len().max(1) as f64;
    let sum = |f: fn(&Cost) -> f64| rows.iter().map(|r| f(&r.cost)).sum::<f64>();
    let calls = sum(|c| c.calls as f64);
    out.push_str(&format!(
        "success {}/{}; per task: {:.1} calls, {:.0} ms, {:.0} tokens, {:.0} re-read; {:.0} ms per call\n",
        rows.iter().filter(|r| r.ok).count(),
        rows.len(),
        calls / n,
        sum(|c| c.ms) / n,
        sum(|c| c.tokens as f64) / n,
        sum(|c| c.reread as f64) / n,
        sum(|c| c.ms) / calls.max(1.0),
    ));
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a benchmark: run it by name, see the module docs"]
async fn browser_task_benchmark() {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let set = Some(var("BROWSER_TASKS")).filter(|s| !s.is_empty()).unwrap_or_else(|| "tuning".into());
    let direct = var("BROWSER_TASKS_STYLE") == "direct";
    let only: Vec<String> = var("BROWSER_TASKS_ONLY").split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    let mut log = String::new();
    for _ in 0..var("BROWSER_TASKS_REPEAT").parse().unwrap_or(1) {
        let Some(rows) = run_set(&set, direct, &only, &mut log).await else { return };
        // Held-out tasks are reported as totals only, so that a tuning
        // session does not learn what they are.
        eprintln!("{}", table(&set, &rows, set == "heldout" && var("BROWSER_TASKS_SHOW") != "1"));
    }
    let path = var("BROWSER_TASKS_LOG");
    if !path.is_empty() {
        std::fs::File::create(path).unwrap().write_all(log.as_bytes()).unwrap();
    }
}
