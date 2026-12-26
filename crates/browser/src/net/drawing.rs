//! What Chrome and the shader compiler say of a WebGL drawing gone wrong.
//!
//! A page that never asks whether its shaders compiled shows a black or half
//! picture and says nothing. Chrome notes in the page's log that a program in
//! use is not valid, or that a context was given up. Only after such a line
//! are the compiler's words fetched, which holds the page up for a moment, and
//! only once: the same line from the same place is no news. A context a page
//! gave up itself is no fault, so of lost ones only those are told that Chrome
//! took away.

use super::super::session::Page;
use super::refused;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(5);

/// `this` are the page's programs, `gls` its contexts of one kind: what is
/// said of the programs of these that did not link.
const WORDS_JS: &str = r"function (gls) { const out = []; for (const p of this) for (const g of gls) {
  if (g.isContextLost() || !g.isProgram(p) || g.getProgramParameter(p, g.LINK_STATUS)) continue;
  const bad = (g.getAttachedShaders(p) || []).filter((s) => !g.getShaderParameter(s, g.COMPILE_STATUS));
  for (const s of bad) { const log = g.getShaderInfoLog(s).replace(/\0/g, '').trim(), text = g.getShaderSource(s), lines = /^\s*#\s*line/m.test(text) ? [] : text.split('\n');
    const which = [...new Set([...log.matchAll(/^ERROR: \d+:(\d+)/gm)].map((m) => +m[1]))].filter((n) => lines[n - 1]).slice(0, 3);
    out.push(`WebGL: a ${g.getShaderParameter(s, g.SHADER_TYPE) === g.VERTEX_SHADER ? 'vertex' : 'fragment'} shader did not compile: ${[log, ...which.map((n) => `line ${n}: ${lines[n - 1].trim().slice(0, 200)}`)].join('\n')}`); }
  if (!bad.length) out.push(`WebGL: a program did not link: ${g.getProgramInfoLog(p).replace(/\0/g, '').trim()}`); } return out; }";

/// What is new since `seen`.
pub(super) async fn faults(page: &Page, seen: &mut HashSet<String>) -> Vec<String> {
    let log = tokio::time::timeout(PATIENCE, refused::log(page)).await.unwrap_or_default();
    let (mut out, mut new) = (Vec::new(), Vec::new());
    for line in log.iter().filter(|line| line.source() == "rendering") {
        let text = line.text();
        if text.contains("Too many active WebGL contexts") {
            if seen.insert(text.to_string()) {
                out.push(text.to_string());
            }
        } else if text.contains("program not valid") || text.contains("program not linked") {
            let from = format!("{text} {}", line.0["stackTrace"]);
            if !seen.contains(&from) {
                new.push(from);
            }
        }
    }
    if !new.is_empty() {
        // Without an answer it is asked again at the next look.
        if let Ok(Some(said)) = tokio::time::timeout(PATIENCE, words(page)).await {
            seen.extend(new);
            out.extend(said.into_iter().filter(|said| seen.insert(said.clone())));
        }
        let _ = page.send("Runtime.releaseObjectGroup", json!({"objectGroup": GROUP})).await;
    }
    out
}

const GROUP: &str = "meccha-drawing";

async fn words(page: &Page) -> Option<Vec<String>> {
    let programs = all(page, "WebGLProgram").await?;
    let mut out = Vec::new();
    for kind in ["WebGL2RenderingContext", "WebGLRenderingContext"] {
        let gls = all(page, kind).await?;
        let ask = json!({"objectId": programs, "functionDeclaration": WORDS_JS, "arguments": [{"objectId": gls}], "returnByValue": true});
        let said = page.send("Runtime.callFunctionOn", ask).await.ok()?;
        out.extend(said.pointer("/result/value")?.as_array()?.iter().filter_map(|v| v.as_str().map(str::to_string)));
        if !out.is_empty() {
            break;
        }
    }
    Some(out)
}

/// Every object of the page that is a `kind`, as one list.
async fn all(page: &Page, kind: &str) -> Option<Value> {
    let kind = page.send("Runtime.evaluate", json!({"expression": format!("{kind}.prototype"), "objectGroup": GROUP})).await.ok()?;
    let ask = json!({"prototypeObjectId": kind.pointer("/result/objectId")?, "objectGroup": GROUP});
    page.send("Runtime.queryObjects", ask).await.ok()?.pointer("/objects/objectId").cloned()
}
