//! `shot {views: [...]}`: one page seen in several sizes or states, a picture
//! of each. It is a `batch` in other words, and everything downstream
//! (permissions, the comparison with the last look) sees the steps it is.

use crate::tools::browser::{endpoint_of, BROWSER_ACTIONS};
use serde_json::{json, Map, Value};

/// What says the size of a view.
const SIZE: &[&str] = &["width", "height", "phone"];

/// Where a call says why it cannot be read.
pub const WRONG: &str = "\u{0}wrong";

/// A list given as the file it is kept in: its steps, from loading the page on.
pub fn from_file(params: &mut Map<String, Value>, key: &str) -> Option<Vec<Value>> {
    let path = params.get(key)?.as_str().map(str::trim).filter(|p| p.ends_with(".json"))?.to_string();
    params.shift_remove(key);
    let read = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
    let mut all = match read {
        Ok(Value::Object(all)) => all,
        Ok(Value::Array(list)) => [(key.to_string(), Value::Array(list))].into_iter().collect(),
        Ok(_) => Map::new(),
        Err(why) => {
            params.insert(WRONG.into(), json!(format!("{path} could not be read: {why}")));
            return None;
        }
    };
    let mut steps = Vec::new();
    if let Some(url) = all.shift_remove("url") {
        steps.push(json!({"action": "navigate", "params": {"url": url}}));
    }
    if let Some(size) = all.shift_remove("size") {
        steps.push(json!({"action": "viewport_size", "params": size_of(&size)}));
    }
    let list = |all: &mut Map<String, Value>, k: &str| match all.shift_remove(k) {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    steps.extend(list(&mut all, "before"));
    let own = list(&mut all, "steps");
    if own.is_empty() {
        all.extend(std::mem::take(params));
        let Some(seen) = self::steps(&mut all) else {
            params.insert(WRONG.into(), json!(format!("{path} holds no views and no steps")));
            return None;
        };
        steps.extend(seen);
    } else {
        steps.extend(own);
    }
    Some(steps)
}

/// A call that took several pictures, as the file it can be repeated from:
/// the word for the list, and what the file holds. `before`: what was done on
/// the page since it was loaded. `None` where the same steps need not find
/// the same things.
pub fn to_keep(input: &Value, url: &str, before: &[Value], size: Option<(u32, u32)>) -> Option<(&'static str, Value)> {
    let (action, mut all) = crate::tools::browser::as_given(input).ok()?;
    let key = match action.as_str() {
        "shot" | "screenshot" => "views",
        "batch" => "steps",
        _ => return None,
    };
    let mut list = all.shift_remove(key)?;
    if let Some(text) = list.as_str() {
        list = serde_json::from_str(text).ok()?;
    }
    let steps = crate::tools::browser::parse_call(input).ok()?.params.get("steps")?.as_array()?.clone();
    let mut keep = Map::new();
    if steps.first()?.get("action")?.as_str()? != "navigate" {
        keep.insert("url".into(), json!(url));
        let first = steps.iter().position(|s| s["action"] == "shot").unwrap_or(0);
        if let Some((w, h)) = size.filter(|_| steps[..first].iter().all(|s| s["action"] != "viewport_size")) {
            keep.insert("size".into(), json!([w, h]));
        }
        if !before.is_empty() {
            keep.insert("before".into(), json!(before));
        }
    }
    keep.insert(key.into(), list);
    keep.extend(all);
    let keep = Value::Object(keep);
    // A number is another thing's after a change.
    let all = json!([keep, steps]).to_string();
    (!all.contains("index\":")).then_some((key, keep))
}

/// The steps of a `shot` that names what to set before the picture; `None`
/// for one of the page as it stands.
pub fn steps(params: &mut Map<String, Value>) -> Option<Vec<Value>> {
    let kept = from_file(params, "views");
    if kept.is_some() || params.contains_key(WRONG) {
        return kept;
    }
    let views = match params.shift_remove("views") {
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        Some(v) => v,
        None if SIZE.iter().chain(&["size"]).any(|k| params.contains_key(*k)) => Value::Object(std::mem::take(params)),
        None => return None,
    };
    let views = match views {
        Value::Array(all) if all.is_empty() => return None,
        Value::Array(all) => all,
        Value::Null => return None,
        one => vec![one],
    };
    // What stands beside `views` holds for each.
    let shared = std::mem::take(params);
    Some(views.iter().enumerate().flat_map(|(i, v)| view(i + 1, v, &shared)).collect())
}

fn view(nth: usize, given: &Value, shared: &Map<String, Value>) -> Vec<Value> {
    let mut size = Map::new();
    let (mut before, mut shot, mut name) = (Vec::new(), shared.clone(), None);
    let mut told: Vec<String> = Vec::new();
    let mut set = |action: &str, params: Value| before.push(json!({"action": action, "params": params}));
    match given {
        Value::Object(all) if all.get("action").is_some_and(Value::is_string) => {
            told.push(format!("{} {}", all["action"].as_str().unwrap_or(""), all.get("target").and_then(Value::as_str).unwrap_or("")).trim().to_string());
            before.push(given.clone());
        }
        Value::Object(all) => {
            for (key, v) in all {
                match key.as_str() {
                    k if SIZE.contains(&k) => {
                        size.insert(key.clone(), v.clone());
                    }
                    "size" | "viewport" => size.extend(size_of(v)),
                    "name" | "label" | "state" if v.is_string() => name = v.as_str().map(str::to_string),
                    "steps" => {
                        told.push("steps".into());
                        v.as_array().into_iter().flatten().for_each(|s| set("", s.clone()));
                    }
                    "url" => {
                        told.push(short(v));
                        set("navigate", json!({"url": v}));
                    }
                    "js" | "code" | "script" | "evaluate" => {
                        told.push(short(v));
                        set("evaluate", json!({"code": v}));
                    }
                    action if endpoint_of(action).is_some() || crate::pilot::OWN.iter().any(|(n, _, _)| *n == action) || BROWSER_ACTIONS.iter().any(|(n, _)| *n == action) || matches!(action, "hover" | "goto" | "press" | "type") => {
                        told.push(format!("{action} {}", short(v)));
                        set(action, with(action, v));
                    }
                    _ => {
                        shot.insert(key.clone(), v.clone());
                    }
                }
            }
        }
        v if !size_of(v).is_empty() => size = size_of(v),
        Value::String(s) if s.contains("://") => {
            told.push(short(given));
            set("navigate", json!({"url": s}));
        }
        _ => {
            told.push(short(given));
            set("evaluate", json!({"code": given}));
        }
    }
    let side = |k: &str| size.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()));
    match (side("width"), side("height")) {
        (None, None) if size.is_empty() => {}
        (None, None) => told.insert(0, "phone".into()),
        (w, h) => told.insert(0, [w, h].map(|s| s.map_or_else(|| "?".into(), |s| s.to_string())).join("x")),
    }
    let mut steps = Vec::new();
    if !size.is_empty() {
        steps.push(json!({"action": "viewport_size", "params": size}));
    }
    steps.extend(before.into_iter().map(|s| if s["action"] == "" { s["params"].clone() } else { s }));
    let told = name.unwrap_or_else(|| told.join(", "));
    shot.insert("view".into(), json!(format!("view {nth}{}", if told.is_empty() { String::new() } else { format!(" ({told})") })));
    steps.push(json!({"action": "shot", "params": shot}));
    steps
}

/// `"390x844"`, `[390, 844]`, `"phone"`, `{width, height}`.
fn size_of(v: &Value) -> Map<String, Value> {
    let of = |w: &Value, h: &Value| json!({"width": w, "height": h}).as_object().cloned().unwrap_or_default();
    match v {
        Value::Object(m) => m.iter().filter(|(k, _)| SIZE.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(two) if two.len() == 2 && two.iter().all(Value::is_u64) => of(&two[0], &two[1]),
        Value::String(s) if matches!(s.trim(), "phone" | "mobile") => json!({"phone": true}).as_object().cloned().unwrap_or_default(),
        Value::String(s) => match s.trim().split_once(['x', '×', 'X']).map(|(w, h)| (w.trim().parse::<u32>(), h.trim().parse::<u32>())) {
            Some((Ok(w), Ok(h))) => of(&json!(w), &json!(h)),
            _ => Map::new(),
        },
        _ => Map::new(),
    }
}

/// `{click: "Menu"}`: the action with what it is most often given.
fn with(action: &str, v: &Value) -> Value {
    match (action, v) {
        (_, Value::Object(_)) => v.clone(),
        (_, Value::Bool(true) | Value::Null) => json!({}),
        // Nobody looks after a minute: those are milliseconds.
        ("wait", Value::Number(n)) => json!({"seconds": n.as_f64().map(|n| if n >= 50.0 { n / 1000.0 } else { n })}),
        ("wait", _) => json!({"for": v}),
        ("navigate" | "goto", _) => json!({"url": v}),
        ("send_keys" | "press", _) => json!({"keys": v}),
        ("find_text", _) => json!({"text": v}),
        ("scroll", Value::Number(_)) => json!({"pages": v}),
        (_, Value::Number(_)) => json!({"index": v}),
        _ => json!({"target": v}),
    }
}

fn short(v: &Value) -> String {
    let text = v.as_str().map_or_else(|| v.to_string(), str::to_string);
    super::page::cap(&text.split_whitespace().collect::<Vec<_>>().join(" "), 60)
}

/// The view step `i` belongs to, of those a call was read as.
pub(super) fn named(steps: &[Value], i: usize) -> Option<&str> {
    steps.get(i..)?.iter().find_map(|s| s["params"]["view"].as_str())
}

/// Tell the views by their names, where steps are told by their number.
pub(super) fn tell(steps: Option<&Value>, body: &mut Map<String, Value>) {
    let Some(steps) = steps.and_then(Value::as_array) else { return };
    let Some(done) = body.get_mut("steps").and_then(Value::as_array_mut) else { return };
    let ran = done.len();
    for (i, entry) in done.iter_mut().enumerate() {
        if let (Some(view), Some(entry)) = (steps.get(i).and_then(|s| s["params"]["view"].as_str()), entry.as_object_mut()) {
            entry.insert("view".into(), json!(view));
        }
    }
    let of = named(steps, ran.saturating_sub(1)).map(str::to_string);
    if let (Some(of), Some(Value::String(error))) = (of, body.get_mut("error")) {
        if let Some(why) = error.strip_prefix(&format!("step {ran}: ")) {
            *error = format!("{of}: {why}");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tools::browser::parse_call;
    use serde_json::{json, Value};

    // Taken once, repeated from the file, which begins with loading the page.
    #[test]
    fn views_are_kept_and_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("views-1.json");
        let path = file.display().to_string();
        let input = json!({"action": "shot", "params": {"views": [{"js": "openMenu()"}, "390x844"], "full": true}});
        let before = [json!({"action": "click", "params": {"target": "Start"}})];
        let (key, set) = super::to_keep(&input, "http://localhost/", &before, Some((1280, 800))).unwrap();
        std::fs::write(&file, set.to_string()).unwrap();
        let actions: Vec<String> = read(json!({"action": "shot", key: path})).into_iter().map(|(a, _)| a).collect();
        assert_eq!(actions, ["navigate", "viewport_size", "click", "evaluate", "shot", "viewport_size", "shot"]);
        let call = parse_call(&json!({"action": "batch", "steps": path})).unwrap();
        assert_eq!((&call.params["steps"][4]["params"]["full"], &call.params["steps"][1]["params"]), (&json!(true), &json!({"width": 1280, "height": 800})));
        // Run from the file it is not kept anew; a number is not kept at all.
        assert!(super::to_keep(&json!({"action": "shot", "views": path}), "", &[], None).is_none());
        assert!(super::to_keep(&json!({"action": "shot", "views": [{"click": 3}, {"action": "click", "index": 4}]}), "", &[], None).is_none());
        // Steps, as a bare list by hand; and a file that is not there.
        std::fs::write(&file, json!([{"action": "scroll"}, {"action": "shot"}]).to_string()).unwrap();
        assert_eq!(read(json!({"action": "batch", "steps": path})).len(), 2);
        std::fs::remove_file(&file).unwrap();
        assert!(parse_call(&json!({"action": "shot", "views": path})).unwrap_err().contains("views-1.json could not be read"));
    }

    fn read(input: Value) -> Vec<(String, String)> {
        let call = parse_call(&input).unwrap();
        assert_eq!(call.action, "batch", "{input}");
        call.params["steps"].as_array().unwrap().iter().map(|s| (s["action"].as_str().unwrap().to_string(), s["params"]["view"].as_str().unwrap_or("").to_string())).collect()
    }

    // The ways a view is written, each with its picture and its name.
    #[test]
    fn a_shot_of_several_views_is_the_steps_it_takes() {
        let all = read(json!({"action": "shot", "full": true, "views": [
            {"width": 390, "height": 844}, {"size": "1280x800", "js": "openMenu()"}, "820x1180", {"click": "Menu", "name": "menu open"}, {"action": "send_keys", "keys": "Escape"}, {"phone": true}, {"url": "http://localhost/b"}]}));
        let actions: Vec<&str> = all.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(actions, ["viewport_size", "shot", "viewport_size", "evaluate", "shot", "viewport_size", "shot", "click", "shot", "send_keys", "shot", "viewport_size", "shot", "navigate", "shot"]);
        let named: Vec<&str> = all.iter().filter(|(a, _)| a == "shot").map(|(_, v)| v.as_str()).collect();
        assert_eq!(named, ["view 1 (390x844)", "view 2 (1280x800, openMenu())", "view 3 (820x1180)", "view 4 (menu open)", "view 5 (send_keys)", "view 6 (phone)", "view 7 (http://localhost/b)"]);
        let call = parse_call(&json!({"action": "screenshot", "params": {"views": "[{\"width\": 390}]", "full": true, "file_name": "a.png"}})).unwrap();
        assert_eq!(call.params["steps"][1]["params"], json!({"full": true, "file_name": "a.png", "view": "view 1 (390x?)"}));
        // Its size alone, and one inside other steps.
        assert_eq!(read(json!({"action": "shot", "width": 390, "height": 844})).len(), 2);
        assert_eq!(read(json!({"action": "batch", "steps": [{"action": "navigate", "url": "http://localhost/"}, {"action": "shot", "views": ["390x844", "1280x800"]}]})).len(), 5);
        // The page as it stands is a picture as ever.
        for plain in [json!({"action": "shot"}), json!({"action": "shot", "views": []}), json!({"action": "shot", "clip": "0,0,9,9"})] {
            assert_eq!(parse_call(&plain).unwrap().action, "shot");
        }
        // What a view does is judged as what it is.
        assert!(crate::tools::browser::hands_over_a_file(&json!({"action": "shot", "views": [{"upload_file": {"index": 3, "path": "a.pdf"}}]})));
    }
}
