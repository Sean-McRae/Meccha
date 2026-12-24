//! The browser as the user reads it in the conversation: what the agent
//! did in plain words (`Click "Save"`, `Press ↑ →`), and under it what the
//! page answered, a grid standing as it does on the page.

use crate::theme;
use crate::tools::browser::{parse_call, result_summary};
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

/// The address without what every address has.
fn place(url: &str) -> String {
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
    let on = s("target")
        .map(|t| format!("\"{}\"", short(t, 50)))
        .or_else(|| n("index").map(|i| format!("[{i}]")))
        .or_else(|| Some(format!("({}, {})", n("x")?, n("y")?)));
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
        "send_keys" => with("Press", s("keys").map(|k| keycaps(&short(k, 60)))),
        "key_press" | "key_hold" => with(if call.action == "key_hold" { "Hold" } else { "Press" }, p.get("key").and_then(Value::as_str).map(keycaps)),
        "mouse_drag" | "drag_native" => match (on, quoted("to")) {
            (Some(a), Some(b)) => format!("Drag {a} to {b}"),
            (a, _) => with("Drag", a),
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
            _ => with("Wait", n("seconds").map(|s| format!("{s} s"))),
        },
        "js" | "evaluate" => with("Run", s("code").map(|c| short(c, 60))),
        "batch" => match p.get("steps").and_then(Value::as_array) {
            Some(steps) => {
                let said: Vec<String> = steps.iter().take(3).map(action_phrase).filter(|s| !s.is_empty()).collect();
                let more = steps.len().saturating_sub(said.len());
                let more = if more > 0 { format!(", +{more} more") } else { String::new() };
                short(&format!("{}{more}", said.join(", ")), 90)
            }
            None => "Several steps".into(),
        },
        "upload_file" => with("Upload", s("path").map(|p| short(p.rsplit('/').next().unwrap_or(p), 50))),
        "tabs" => "List the tabs".into(),
        "switch" => with("Go to tab", s("tab_id").map(str::to_string)),
        "close" => "Close the tab".into(),
        "stop" => "Close the browser".into(),
        "start" => "Open the browser".into(),
        "help" => with("Look up", s("about").map(str::to_string)),
        _ => crate::tools::browser::call_label(input),
    }
}

/// The rows under an action: what it came to, then what changed on the
/// page. `more` shows further changes.
pub fn result_rows(output: &str, width: usize, more: bool, color: bool) -> Vec<String> {
    let text = |s: &str| theme::paint_hex(theme::TEXT, &theme::truncate_visible(s, width), color);
    let muted = |s: &str| theme::paint_hex(theme::MUTED, &theme::truncate_visible(s, width), color);
    let out = crate::security::provenance::body(output);
    let (head, after) = match out.split_once("--- changes ---\n") {
        Some((h, a)) => (h, Some(a)),
        None => (out, None),
    };
    let page = head.lines().find_map(|l| l.strip_prefix("--- page: ")).map(|l| l.trim_end_matches(" ---"));
    let mut rows = Vec::new();
    if let Some(p) = page {
        // `Title http://…`: the title, and where it is.
        let (title, at) = p.rsplit_once(' ').unwrap_or(("", p));
        let title = theme::paint_bold(theme::TEXT, &theme::truncate_visible(title, width * 2 / 3), color);
        rows.push(format!("{title} {}", muted_at(&place(at), width / 3, color)).trim_start().to_string());
    } else {
        let said = result_summary(head);
        // The header has said which keys; what they did comes next.
        if after.is_none() || !said.starts_with("Sent keys") {
            rows.push(text(&said));
        }
    }
    let Some(after) = after else { return rows };
    let (limit, mut shown, mut left) = (if more { 24 } else { CHANGES }, 0, 0);
    let mut lines = after.lines().filter(|l| !l.trim().is_empty()).peekable();
    while let Some(l) = lines.next() {
        if l.trim_start().starts_with("--- ") {
            break;
        }
        if l.trim_start().starts_with("grid of ") {
            let mut cells: Vec<Vec<&str>> = Vec::new();
            while let Some(r) = lines.next_if(|l| l.contains(" | ")) {
                cells.push(r.trim().split(" | ").map(str::trim).collect());
            }
            rows.extend(grid_rows(&cells, width, color));
            continue;
        }
        // What stands there now says what left; alone, it is the news.
        if l.starts_with("gone: ") && !rows.is_empty() {
            continue;
        }
        if shown == limit {
            left += 1;
            continue;
        }
        shown += 1;
        let l = l.trim();
        // The number is the agent's handle, not something to read.
        let l = match l.strip_prefix('[').and_then(|r| r.split_once("] ")) {
            Some((i, rest)) if i.bytes().all(|b| b.is_ascii_digit()) => rest,
            _ => l,
        };
        rows.push(if rows.is_empty() { text(l) } else { muted(l) });
    }
    if left > 0 {
        rows.push(muted(&theme::more_lines(left)));
    }
    if rows.is_empty() {
        rows.push(text(&result_summary(head)));
    }
    rows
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
        assert_eq!(said("state", json!({})), "Look at the page");
        assert_eq!(said("batch", json!({"steps": [{"action": "click", "params": {"target": "A"}}, {"action": "go_back"}]})), "Click \"A\", Go back");
        // What was typed may be a secret.
        assert_eq!(said("input", json!({"target": "Password", "text": "hunter2"})), "Type into \"Password\"");
        assert_eq!(said("fill", json!({"fields": {"Email": "a@b.c", "Code": "991"}})), "Fill in Email, Code");
        // Anything without words of its own still says its name.
        assert!(said("dialog_mode", json!({"mode": "manual"})).starts_with("dialog_mode"));
    }

    #[test]
    fn a_result_shows_what_the_page_did() {
        let keys = "{\"ok\":true,\"extracted_content\":\"Sent keys: Tab\"}\n--- changes ---\nTotal 12\ngrid of 2 rows, 2 columns (· is empty):\n· | 128\n4 | ·\n[4] button \"Pay\"";
        let fenced = crate::security::provenance::envelope("browser:page", "c", keys);
        assert_eq!(result_rows(&fenced, 60, false, false), ["Total 12", "  ·  128", "  4    ·", "button \"Pay\""]);
        let page = "{\"ok\":true,\"extracted_content\":\"Navigated to https://a.test/x\"}\n--- page: My shop https://a.test/x ---\n# Hello";
        assert_eq!(result_rows(page, 60, false, false), ["My shop a.test/x"]);
        let swapped = "{\"ok\":true,\"extracted_content\":\"Sent keys: Tab\"}\n--- changes ---\nTotal 12\ngone: Total 9";
        assert_eq!(result_rows(swapped, 60, false, false), ["Total 12"]);
        let closed = "{\"ok\":true,\"extracted_content\":\"Sent keys: Escape\"}\n--- changes ---\ngone: Cookies?";
        assert_eq!(result_rows(closed, 60, false, false), ["gone: Cookies?"]);
        let long = format!("{{\"ok\":true,\"extracted_content\":\"Clicked\"}}\n--- changes ---\n{}", "line\n".repeat(9));
        let rows = result_rows(&long, 60, false, false);
        assert_eq!((rows.len(), rows[0].as_str()), (5, "Clicked"));
        assert!(rows[4].contains('6'), "{rows:?}");
        assert!(result_rows(&long, 60, true, false).len() > 9);
        assert_eq!(result_rows("{\"ok\":true}", 60, false, false), ["ok"]);
    }
}
