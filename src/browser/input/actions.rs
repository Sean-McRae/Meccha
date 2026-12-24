//! The 24 Pyris registry entries (Part D §10-§12), in registration order,
//! with verbatim descriptions and param declarations: [`pyris_actions`].
//! Two of them override browser-use built-ins of the same name
//! (`screenshot`, `evaluate`); `batch` runs its steps through
//! [`ActDispatch`].
//!
//! Each entry is a [`PyrisAction`]: `run` reads its params with [`Args`]
//! (defaults filled from the declaration, pydantic-style lax coercion) and
//! calls the named Rust port of the Pyris function.

use super::super::pyfmt::{py_float, py_float_str, py_json, py_repr, py_round_int, py_str, truthy};
use super::frames::py_type as py_type_name;
use super::super::traits::{
    ActDispatch, Action, ActionCtx, ActionError, ActionResult, ParamKind, ParamSpec, SYNTHETIC_BASE,
};
use super::capture_hook::capture_hook;
use super::dialogs::{note_dismissed_by_stop_loading, dialog_mode, resolve_dialog};
use super::frames::synthetic_entry;
use super::keys::{key_down, key_hold, key_press, key_up, type_paced};
use super::mouse::{drag_native, mouse_click, mouse_down, mouse_drag, mouse_hold, mouse_move, mouse_up, mouse_wheel, TargetArgs};
use super::num::PyNum;
use super::state::next_shot_seq;
use super::targeting::{main_viewport, node_for_index, resolve_target_ctx, scroll_offset, send};
use super::touch::{touch_swipe, touch_tap};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// pyris: `_WINDMOUSE_ACTIONS`: the steps `batch(fast=true)` forces straight.
pub const WINDMOUSE_ACTIONS: &[&str] = &["mouse_move", "mouse_click", "mouse_down", "mouse_up", "mouse_drag", "mouse_hold"];

type RunFn = for<'a> fn(&'a ActionCtx, Args) -> BoxFuture<'a, Result<ActionResult, ActionError>>;

/// One Pyris registry entry.
pub struct PyrisAction {
    pub name: &'static str,
    pub description: &'static str,
    pub params: &'static [ParamSpec],
    pub terminates_sequence: bool,
    run: RunFn,
}

impl Action for PyrisAction {
    fn name(&self) -> &'static str {
        self.name
    }
    fn description(&self) -> &'static str {
        self.description
    }
    fn params(&self) -> &'static [ParamSpec] {
        self.params
    }
    fn terminates_sequence(&self) -> bool {
        self.terminates_sequence
    }
    fn run<'a>(&'a self, ctx: &'a ActionCtx, params: Map<String, Value>) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let args = Args::new(self.name, self.params, params)?;
            (self.run)(ctx, args).await
        })
    }
}

// ---------------------------------------------------------------------------
// Params

/// An action's params after defaults and coercion. A param the caller gave
/// is coerced the way pydantic's lax mode does (`2` for a float field is
/// `2.0`, `5.0` for an int field is `5`); a default stays exactly as
/// declared (pydantic never validates defaults, so `w: float = 1` stays the
/// int `1`).
pub struct Args {
    map: Map<String, Value>,
    provided: HashSet<String>,
}

fn invalid(action: &str, params: &Map<String, Value>, field: &str, why: &str) -> ActionError {
    ActionError::value(format!(
        "Invalid parameters {} for action {action}: {field}: {why}",
        py_repr(&Value::Object(params.clone()))
    ))
}

fn coerce(kind: ParamKind, name: &str, v: &Value) -> Result<Value, &'static str> {
    match (kind, v) {
        (ParamKind::Int, Value::Number(n)) => {
            if n.is_i64() || n.is_u64() {
                Ok(v.clone())
            } else {
                let f = n.as_f64().unwrap_or(f64::NAN);
                if f.fract() == 0.0 && f.is_finite() {
                    Ok(json!(f as i64))
                } else {
                    Err("Input should be a valid integer, got a number with a fractional part")
                }
            }
        }
        (ParamKind::Int, Value::Bool(b)) => Ok(json!(*b as i64)),
        (ParamKind::Int, Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .map(|i| json!(i))
            .map_err(|_| "Input should be a valid integer, unable to parse string as an integer"),
        (ParamKind::Int, _) => Err("Input should be a valid integer"),
        (ParamKind::Float, Value::Number(n)) => Ok(json!(n.as_f64().unwrap_or(0.0))),
        (ParamKind::Float, Value::Bool(b)) => Ok(json!(if *b { 1.0 } else { 0.0 })),
        (ParamKind::Float, Value::String(_)) => py_float(v)
            .filter(|f| f.is_finite())
            .map(|f| json!(f))
            .ok_or("Input should be a valid number, unable to parse string as a number"),
        (ParamKind::Float, _) => Err("Input should be a valid number"),
        (ParamKind::Str, Value::String(_)) => Ok(v.clone()),
        (ParamKind::Str, _) => Err("Input should be a valid string"),
        (ParamKind::Bool, Value::Bool(_)) => Ok(v.clone()),
        (ParamKind::Bool, Value::Number(n)) => match n.as_f64() {
            Some(f) if f == 0.0 => Ok(json!(false)),
            Some(f) if f == 1.0 => Ok(json!(true)),
            _ => Err("Input should be a valid boolean"),
        },
        (ParamKind::Bool, Value::String(s)) => match s.to_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(json!(false)),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(json!(true)),
            _ => Err("Input should be a valid boolean, unable to interpret input"),
        },
        (ParamKind::Bool, _) => Err("Input should be a valid boolean"),
        (ParamKind::List, Value::Array(items)) => {
            // `modifiers: list[str]`, `steps: list[dict]`.
            let ok = match name {
                "steps" => items.iter().all(Value::is_object),
                _ => items.iter().all(Value::is_string),
            };
            if ok {
                Ok(v.clone())
            } else if name == "steps" {
                Err("Input should be a valid dictionary")
            } else {
                Err("Input should be a valid string")
            }
        }
        (ParamKind::List, _) => Err("Input should be a valid list"),
        (ParamKind::Object, Value::Object(_)) | (ParamKind::Any, _) => Ok(v.clone()),
        (ParamKind::Object, _) => Err("Input should be a valid dictionary"),
    }
}

impl Args {
    /// Fill defaults and coerce `params` against `spec`. Unknown keys are
    /// ignored here (the registry rejects them before dispatch).
    pub fn new(action: &str, spec: &[ParamSpec], params: Map<String, Value>) -> Result<Args, ActionError> {
        let mut map = Map::new();
        let mut provided = HashSet::new();
        for p in spec {
            match params.get(p.name) {
                Some(Value::Null) if p.optional => {
                    map.insert(p.name.into(), Value::Null);
                    provided.insert(p.name.to_string());
                }
                Some(Value::Null) => return Err(invalid(action, &params, p.name, "Input should not be None")),
                Some(v) => {
                    let c = coerce(p.kind, p.name, v).map_err(|why| invalid(action, &params, p.name, why))?;
                    map.insert(p.name.into(), c);
                    provided.insert(p.name.to_string());
                }
                None => match p.default_value() {
                    Some(d) => {
                        map.insert(p.name.into(), d);
                    }
                    None => return Err(invalid(action, &params, p.name, "Field required")),
                },
            }
        }
        Ok(Args { map, provided })
    }

    fn get(&self, k: &str) -> Option<&Value> {
        self.map.get(k).filter(|v| !v.is_null())
    }
    /// The value, `None` for null/absent.
    pub fn raw(&self, k: &str) -> Option<&Value> {
        self.get(k)
    }
    pub fn int(&self, k: &str) -> Option<i64> {
        self.get(k).and_then(Value::as_i64)
    }
    /// An `int` param as a Python int.
    pub fn int_num(&self, k: &str) -> Option<PyNum> {
        self.int(k).map(PyNum::Int)
    }
    /// A `float` param: a float when given, the declared default as typed.
    pub fn float_num(&self, k: &str) -> Option<PyNum> {
        let v = self.get(k)?;
        if self.provided.contains(k) {
            v.as_f64().map(PyNum::Float)
        } else {
            PyNum::from_json(v)
        }
    }
    pub fn f64(&self, k: &str) -> Option<f64> {
        self.get(k).and_then(Value::as_f64)
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        self.get(k).and_then(Value::as_str)
    }
    pub fn bool(&self, k: &str) -> bool {
        self.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    fn target(&self, x: &str, y: &str, index: &str, frame_id: &str, selector: &str) -> TargetArgs {
        TargetArgs {
            x: self.int_num(x),
            y: self.int_num(y),
            index: self.int(index),
            frame_id: self.str(frame_id).map(str::to_string),
            selector: self.str(selector).map(str::to_string),
        }
    }
    fn required_str(&self, k: &str) -> &str {
        self.str(k).unwrap_or_default()
    }
    fn required_int(&self, k: &str) -> PyNum {
        self.int_num(k).unwrap_or(PyNum::Int(0))
    }
}

const fn p(name: &'static str, kind: ParamKind, optional: bool, default: Option<&'static str>) -> ParamSpec {
    ParamSpec {
        name,
        kind,
        optional,
        default,
        description: "",
    }
}

// ---------------------------------------------------------------------------
// Descriptions and params (generated from pyris_input.py, verbatim)

/// pyris: `viewport_size`'s description, verbatim.
pub const VIEWPORT_SIZE_DESCRIPTION: &str = "Report viewport size in pixels (the coordinate space for all mouse actions).";
pub const VIEWPORT_SIZE_PARAMS: &[ParamSpec] = &[
];

/// pyris: `stop_loading`'s description, verbatim.
pub const STOP_LOADING_DESCRIPTION: &str = "Recover a wedged session WITHOUT restarting it: abort any in-flight navigation (CDP Page.stopLoading), interrupt a currently-running script that is hogging the page's JS thread (CDP Runtime.terminateExecution), and dismiss a blocking JS dialog (alert/confirm/beforeunload). Use when /state or other reads time out because an unresponsive page is jamming the browser event bus -- either an ad-redirect loop that never settles (a stuck navigation) OR a heavy/hostile page whose own script (ad auctions, trackers, consent scripts) is pegging its JS thread so hard that nothing needing that thread (DOM reads, screenshots) can get a turn, even though nothing is still loading. This issues DIRECT CDP calls, which bypass the event bus, so it works even while the bus is stuck.";
pub const STOP_LOADING_PARAMS: &[ParamSpec] = &[
];

/// pyris: `screenshot`'s description, verbatim.
pub const SCREENSHOT_DESCRIPTION: &str = "Take a screenshot of the current viewport and save it to a file, returning the path. Served from the live frame store (a JPEG, ~30ms) when one is running; GET /shot?fresh=1 forces a lossless PNG capture. If file_name is omitted, a unique name is auto-generated every call (safe to call repeatedly in a fast batch to catch a transient animation/spinner — each call always gets its OWN file, never overwriting a previous one).";
pub const SCREENSHOT_PARAMS: &[ParamSpec] = &[
    p("file_name", ParamKind::Str, true, Some("null")),
];

/// pyris: `evaluate`'s description, verbatim.
pub const EVALUATE_DESCRIPTION: &str = "Execute browser JavaScript. Best practice: wrap in IIFE (function(){...})() with try-catch for safety. Use ONLY browser APIs (document, window, DOM). NO Node.js APIs (fs, require, process). Example: (function(){try{const el=document.querySelector('#id');return el?el.value:'not found'}catch(e){return 'Error: '+e.message}})() Avoid comments. Use for hover, drag, zoom, custom selectors, extract/filter links, or analysing page structure. IMPORTANT: Shadow DOM elements with [index] markers can be clicked directly with click(index) -- do NOT use evaluate() to click them. Only use evaluate for shadow DOM elements that are NOT indexed. Limit output size. Thrown errors (even without a try-catch) report the real message/stack, not just \"Uncaught\". Runs in the SAME JS execution context across every evaluate/`/js` call for the life of the page (reset only by navigation) -- a bare top-level `const x = ...`/`let x = ...` on a second call throws `SyntaxError: Identifier already declared`. Always wrap in an IIFE `(function(){...})()` to avoid this, unless you intend state (a helper function, a counter) to persist for later calls.";
pub const EVALUATE_PARAMS: &[ParamSpec] = &[
    p("code", ParamKind::Str, false, None),
];

/// pyris: `element_bounds`'s description, verbatim.
pub const ELEMENT_BOUNDS_DESCRIPTION: &str = "Viewport bounding box of an indexed element: {x,y,w,h,cx,cy} in viewport px (the coordinate space for mouse actions), plus frame context. cx/cy are the TRUE center (unclamped). Works inside iframes and closed shadow roots — the geometry a blank screenshot cannot show.";
pub const ELEMENT_BOUNDS_PARAMS: &[ParamSpec] = &[
    p("index", ParamKind::Int, false, None),
];

/// pyris: `mouse_move`'s description, verbatim.
pub const MOUSE_MOVE_DESCRIPTION: &str = "Move the real mouse to an indexed element (index), a cross-origin frame element (frame_id+selector), or viewport pixel (x,y). For hover menus, canvas, custom widgets. Travels a human-like curved path from the last known cursor position by default; straight=True jumps instantly.";
pub const MOUSE_MOVE_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("index", ParamKind::Int, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
];

/// pyris: `mouse_click`'s description, verbatim.
pub const MOUSE_CLICK_DESCRIPTION: &str = "Real mouse click on an indexed element (index), a cross-origin frame element (frame_id+selector), or at viewport pixel (x,y). button: left|right|middle. clicks: 2 for double-click. Approaches on a human-like curved path by default; straight=True jumps instantly. modifiers: any of alt/ctrl/meta/shift (e.g. modifiers=[\"shift\"] for a shift-click) -- folded with any key_down you currently have held.";
pub const MOUSE_CLICK_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("button", ParamKind::Str, false, Some("\"left\"")),
    p("clicks", ParamKind::Int, false, Some("1")),
    p("index", ParamKind::Int, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
    p("modifiers", ParamKind::List, true, Some("null")),
];

/// pyris: `wait_for_visual_change`'s description, verbatim.
pub const WAIT_FOR_VISUAL_CHANGE_DESCRIPTION: &str = "Wait for a VISUAL change at a point/region, returning the moment it happens instead of needing a poll-and-decide round-trip per check. For ANY \"react to a visible cue\" situation on any site -- a reaction-time test turning green, a loading spinner disappearing, a button becoming enabled, a countdown finishing -- since this samples raw rendered pixels server-side on a tight internal loop, not DOM state, so it works regardless of how the site implements the change (CSS class, inline style, canvas redraw, video). Target an indexed element (index) or a viewport point (x,y, optionally w,h for a region average instead of one pixel). threshold (0-255, default 30) is how much average color difference counts as \"changed\" -- raise it on a site with visual noise (ads, animations) to avoid a false positive, lower it to catch a subtle change. timeout_seconds (default 10, capped at 30, matching mouse_hold/key_hold's cap) bounds the wait. Returns changed (bool), elapsed_ms, and the sampled color before/after -- combine with mouse_click/key_press in one `batch` call to react at the moment of change, not a model-reasoning-loop later.";
pub const WAIT_FOR_VISUAL_CHANGE_PARAMS: &[ParamSpec] = &[
    p("index", ParamKind::Int, true, Some("null")),
    p("x", ParamKind::Float, true, Some("null")),
    p("y", ParamKind::Float, true, Some("null")),
    p("w", ParamKind::Float, false, Some("1")),
    p("h", ParamKind::Float, false, Some("1")),
    p("timeout_seconds", ParamKind::Float, false, Some("10")),
    p("threshold", ParamKind::Int, false, Some("30")),
    p("poll_ms", ParamKind::Int, false, Some("80")),
];

/// pyris: `mouse_down`'s description, verbatim.
pub const MOUSE_DOWN_DESCRIPTION: &str = "Press mouse button down on an indexed element (index), a cross-origin frame element (frame_id+selector), or at (x,y) and leave it held (for drag sequences). Approaches on a human-like curved path by default; straight=True jumps instantly. modifiers: any of alt/ctrl/meta/shift, folded with any key_down you currently have held.";
pub const MOUSE_DOWN_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("button", ParamKind::Str, false, Some("\"left\"")),
    p("index", ParamKind::Int, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
    p("modifiers", ParamKind::List, true, Some("null")),
];

/// pyris: `mouse_up`'s description, verbatim.
pub const MOUSE_UP_DESCRIPTION: &str = "Release mouse button on an indexed element (index), a cross-origin frame element (frame_id+selector), or at (x,y). Approaches on a human-like curved path by default; straight=True jumps instantly. modifiers: any of alt/ctrl/meta/shift, folded with any key_down you currently have held.";
pub const MOUSE_UP_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("button", ParamKind::Str, false, Some("\"left\"")),
    p("index", ParamKind::Int, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
    p("modifiers", ParamKind::List, true, Some("null")),
];

/// pyris: `mouse_drag`'s description, verbatim.
pub const MOUSE_DRAG_DESCRIPTION: &str = "Drag between two points, each an indexed element (index1/index2), coords (x1,y1 / x2,y2), or a (frame_id1,selector1)/(frame_id2,selector2) pair for a target inside a cross-origin frame the indexed DOM cannot enumerate (e.g. a drag source/target that only has mouse handlers, not a click listener, so it is correctly absent from the click-indexed list -- same resolver mouse_click/mouse_down/mouse_up already use for this, see GET /frames for frame_id), with intermediate moves. For drag-drop AND game swipes. The drag itself travels a human-like curved path by default; straight=True keeps the old fixed-`steps` straight-line interpolation (still needed if a drop target only responds to perfectly steady dragover events). modifiers: any of alt/ctrl/meta/shift, folded with any key_down you currently have held. Raw mouse events only -- for a REAL HTML5 drag (dragstart/dragover/drop), see drag_native instead.";
pub const MOUSE_DRAG_PARAMS: &[ParamSpec] = &[
    p("x1", ParamKind::Int, true, Some("null")),
    p("y1", ParamKind::Int, true, Some("null")),
    p("x2", ParamKind::Int, true, Some("null")),
    p("y2", ParamKind::Int, true, Some("null")),
    p("steps", ParamKind::Int, false, Some("12")),
    p("index1", ParamKind::Int, true, Some("null")),
    p("index2", ParamKind::Int, true, Some("null")),
    p("frame_id1", ParamKind::Str, true, Some("null")),
    p("selector1", ParamKind::Str, true, Some("null")),
    p("frame_id2", ParamKind::Str, true, Some("null")),
    p("selector2", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
    p("modifiers", ParamKind::List, true, Some("null")),
];

/// pyris: `drag_native`'s description, verbatim.
pub const DRAG_NATIVE_DESCRIPTION: &str = "REAL HTML5 drag-and-drop (spec #46) between two points, each an indexed element (index1/index2), coords (x1,y1/x2,y2), or a (frame_id1,selector1)/(frame_id2,selector2) pair -- same target resolver mouse_drag uses, see GET /frames. Unlike mouse_drag (which only ever dispatches raw mouse events -- no dragstart/dragover/drop at all), this drives Chromium's own HTML5 drag machinery via CDP Input.setInterceptDrags + Input.dispatchDragEvent, with a synthesized DataTransfer (one text/plain item) fed into every dragEnter/dragOver/drop -- for draggable=\"true\" sources and drop zones that only respond to the real drag event family. steps (default 10) is the number of intermediate dragOver points between the two ends. Interception is always disabled again before returning, including on failure, so it is never left armed.";
pub const DRAG_NATIVE_PARAMS: &[ParamSpec] = &[
    p("x1", ParamKind::Int, true, Some("null")),
    p("y1", ParamKind::Int, true, Some("null")),
    p("x2", ParamKind::Int, true, Some("null")),
    p("y2", ParamKind::Int, true, Some("null")),
    p("steps", ParamKind::Int, false, Some("10")),
    p("index1", ParamKind::Int, true, Some("null")),
    p("index2", ParamKind::Int, true, Some("null")),
    p("frame_id1", ParamKind::Str, true, Some("null")),
    p("selector1", ParamKind::Str, true, Some("null")),
    p("frame_id2", ParamKind::Str, true, Some("null")),
    p("selector2", ParamKind::Str, true, Some("null")),
];

/// pyris: `mouse_hold`'s description, verbatim.
pub const MOUSE_HOLD_DESCRIPTION: &str = "Press and HOLD a mouse button for N seconds in ONE atomic call, then release — approaching on the same human-like curved path as mouse_click/mouse_down (see straight), with human-like micro-jitter while held. Target an indexed element (index), a cross-origin frame element (frame_id+selector), or raw coords (x,y). button: left|right|middle. seconds capped at 30. For Press & Hold human challenges and held-button canvas targets. Reports actual held duration. modifiers: any of alt/ctrl/meta/shift, folded with any key_down you currently have held.";
pub const MOUSE_HOLD_PARAMS: &[ParamSpec] = &[
    p("seconds", ParamKind::Float, false, Some("1.0")),
    p("index", ParamKind::Int, true, Some("null")),
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("button", ParamKind::Str, false, Some("\"left\"")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("straight", ParamKind::Bool, false, Some("false")),
    p("modifiers", ParamKind::List, true, Some("null")),
];

/// pyris: `mouse_wheel`'s description, verbatim.
pub const MOUSE_WHEEL_DESCRIPTION: &str = "Mouse wheel at (x,y): deltaY>0 scrolls down, deltaX>0 scrolls right. Scroll-chains into whichever frame (same-origin or a cross-origin OOPIF) actually owns the point under (x,y) first, same as a real mouse hovering a nested scrollable iframe, before falling back to the top-level page.";
pub const MOUSE_WHEEL_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, false, None),
    p("y", ParamKind::Int, false, None),
    p("dx", ParamKind::Int, false, Some("0")),
    p("dy", ParamKind::Int, false, Some("0")),
];

/// pyris: `touch_swipe`'s description, verbatim.
pub const TOUCH_SWIPE_DESCRIPTION: &str = "Touch swipe gesture from (x1,y1) to (x2,y2). Use for touch-only canvas games (2048 etc.) where mouse events are ignored.";
pub const TOUCH_SWIPE_PARAMS: &[ParamSpec] = &[
    p("x1", ParamKind::Int, false, None),
    p("y1", ParamKind::Int, false, None),
    p("x2", ParamKind::Int, false, None),
    p("y2", ParamKind::Int, false, None),
    p("steps", ParamKind::Int, false, Some("8")),
];

/// pyris: `touch_tap`'s description, verbatim.
pub const TOUCH_TAP_DESCRIPTION: &str = "Trusted single touch tap at viewport pixel (x,y) or on an indexed element (index) — the touch sibling of mouse_click. Use for touch-only canvases and overlays that ignore mouse events (mobile UIs, emulator button pads, kiosk widgets).";
pub const TOUCH_TAP_PARAMS: &[ParamSpec] = &[
    p("x", ParamKind::Int, true, Some("null")),
    p("y", ParamKind::Int, true, Some("null")),
    p("index", ParamKind::Int, true, Some("null")),
];

/// pyris: `key_press`'s description, verbatim.
pub const KEY_PRESS_DESCRIPTION: &str = "Press a key or chord. key: any single char, or a named key — the full list is advertised by /start under \"keys\" (arrows, enter, escape, tab, backspace, space, delete, insert, home, end, pageup, pagedown, f1-f12, shift, control, alt, meta, capslock, and named punctuation). modifiers: any of alt/ctrl/meta/shift (e.g. key=a modifiers=[ctrl] for Ctrl+A). frame_id (from GET /frames, + optional selector) delivers the key INTO that frame -- a game/emulator/editor inside an iframe -- focusing it first; the result reports what had focus when the key landed, so a key that went nowhere is visible. The key is held for one page frame plus margin (so a frame-polling game loop always sees it; 40ms when the page's frame rate is unknown); hold_ms=N forces a timed hold, 0 an instant tap.";
pub const KEY_PRESS_PARAMS: &[ParamSpec] = &[
    p("key", ParamKind::Str, false, None),
    p("modifiers", ParamKind::List, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
    p("hold_ms", ParamKind::Float, true, Some("null")),
    p("release_ms", ParamKind::Float, false, Some("20")),
];

/// pyris: `type_paced`'s description, verbatim.
pub const TYPE_PACED_DESCRIPTION: &str = "Type a full text string with REALISTIC internal pacing between keystrokes, dispatched ENTIRELY server-side in ONE call -- for any site whose own \"too many pauses\"/inactivity-reset timing would be tripped by the real HTTP round-trip gap BETWEEN separate send_keys/key_press calls. Confirmed live, 2026-10-26: a typing-speed test site reset repeatedly from exactly that inter-call gap, even with zero diagnostic calls between batches -- not from typing speed itself, and not fixable by typing faster/more carefully from the caller side, since the gap is inherent to issuing separate tool calls at all. Dispatches real per-character keydown/keyup events (the same trusted CDP events key_press uses, not a single bulk insertText), so a site tracking individual keystrokes (a WPM counter, a game) sees genuine keystroke-level events -- just with no agent-reasoning-loop gap between them. Types into whatever already has focus -- click/focus the field first (a separate click, or the same `batch` call) the same as any other typing action. IMPORTANT: pass the WHOLE available passage in ONE call, not several smaller calls -- confirmed live, a gap between two separate type_paced calls (e.g. a screenshot taken in between) re-triggers the exact same inactivity-reset this action exists to avoid, just at the inter-call level instead of the inter-character level. cps (characters per second, default 20) sets timing -- confirmed live, 2026-10-26, against a real typing-speed test: 20 cps was clean with zero errors; 25-30 cps produced real dropped/merged keystrokes (a dispatch-reliability ceiling, not site detection -- the same test never flagged 20 cps as \"too fast\", only inactivity gaps ever triggered a reset) -- do not raise this above the 24 cap without first re-verifying accuracy the same way. jitter_pct (default 25) adds small per-character randomness so spacing is not perfectly uniform (a mechanical giveaway some sites flag). Returns chars_typed/chars_requested/elapsed_ms/landing; an unmappable character is skipped (not aborted) and chars_typed will be lower than chars_requested, visible in the result rather than silently wrong. `landing` reports what actually had focus when typing started (as key_press/key_hold already do), so a frame_id+selector that resolved to nothing/the wrong element is visible from the result itself, not just a downstream side-effect check. Never clears existing text or repositions the caret -- it types wherever the real browser caret already is, same as a human typing into that field would. To guarantee end-of-text insertion (or a clean field), clear first with input{clear:true} or send an explicit End key via key_press before calling this.";
pub const TYPE_PACED_PARAMS: &[ParamSpec] = &[
    p("text", ParamKind::Str, false, None),
    p("cps", ParamKind::Float, false, Some("20.0")),
    p("jitter_pct", ParamKind::Float, false, Some("25.0")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
];

/// pyris: `key_hold`'s description, verbatim.
pub const KEY_HOLD_DESCRIPTION: &str = "Hold a key down for N seconds then release (e.g. hold ArrowRight 2s in a game). Capped at 30s. frame_id (+ optional selector) delivers it into that frame, as key_press.";
pub const KEY_HOLD_PARAMS: &[ParamSpec] = &[
    p("key", ParamKind::Str, false, None),
    p("seconds", ParamKind::Float, false, Some("1.0")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
];

/// pyris: `key_down`'s description, verbatim.
pub const KEY_DOWN_DESCRIPTION: &str = "Press a key or modifier DOWN and leave it held -- unlike key_hold, this does NOT auto-release; the key (or alt/ctrl/meta/shift) stays down until a matching key_up, and in the meantime applies automatically to every OTHER mouse/key action issued (a held shift makes the next mouse_click report shiftKey, with no modifiers param needed on that call) -- the session-level counterpart to the one-shot `modifiers` list other actions accept. modifiers: any of alt/ctrl/meta/shift to set on THIS keyDown itself (in addition to whatever is already held). IMPORTANT: a key_down with no matching key_up leaves that key/modifier stuck held for the rest of the session -- always pair it with key_up (a try/finally shape, or inside one `batch` call), especially for a modifier, or every later action will carry it unintentionally.";
pub const KEY_DOWN_PARAMS: &[ParamSpec] = &[
    p("key", ParamKind::Str, false, None),
    p("modifiers", ParamKind::List, true, Some("null")),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
];

/// pyris: `key_up`'s description, verbatim.
pub const KEY_UP_DESCRIPTION: &str = "Release a key previously pressed with key_down (or clear a held modifier). Dispatches ONE keyUp; does nothing to any OTHER key/modifier still held.";
pub const KEY_UP_PARAMS: &[ParamSpec] = &[
    p("key", ParamKind::Str, false, None),
    p("frame_id", ParamKind::Str, true, Some("null")),
    p("selector", ParamKind::Str, true, Some("null")),
];

/// pyris: `dialog_mode`'s description, verbatim.
pub const DIALOG_MODE_DESCRIPTION: &str = "Switch this session's JS-dialog (alert/confirm/prompt/beforeunload) handling: \"auto\" (the default, and the ONLY behavior before this action existed) resolves a dialog the instant it opens -- alert/confirm accepted, prompt dismissed (there is nothing to supply it); \"manual\" instead leaves it open until resolve_dialog runs, surfaced meanwhile as GET /state's pending_dialog {type,message}. Switching modes does not retroactively affect a dialog already resolved.";
pub const DIALOG_MODE_PARAMS: &[ParamSpec] = &[
    p("mode", ParamKind::Str, false, None),
];

/// pyris: `resolve_dialog`'s description, verbatim.
pub const RESOLVE_DIALOG_DESCRIPTION: &str = "Resolve the dialog GET /state currently reports under pending_dialog (only ever non-null in manual dialog_mode): accept (default True) clicks OK/Allow, False clicks Cancel; text supplies the value typed into a \"prompt\" dialog's input (ignored for alert/confirm -- they have no input to fill). Errors if no dialog is currently pending.";
pub const RESOLVE_DIALOG_PARAMS: &[ParamSpec] = &[
    p("accept", ParamKind::Bool, false, Some("true")),
    p("text", ParamKind::Str, true, Some("null")),
];

/// pyris: `batch`'s description, verbatim.
pub const BATCH_DESCRIPTION: &str = "Run an ORDERED list of other /act actions in ONE HTTP + CDP round-trip -- steps=[{\"action\":\"...\", \"params\":{...}}, ...], same action names and params shapes a normal /act call uses. Cuts round-trip count for a multi-step gesture (a paint stroke, a short sequence of game inputs). Aborts on the FIRST step that errors; the response always reports a status array covering every step actually attempted (steps after an abort are never run). Stealth timing (the WindMouse human-motion curve + jitter already built into mouse_move/click/down/up/drag) is preserved between steps by default -- exactly as if each step had been issued as its own /act call; fast=true opts out of it for this call (forces an instant straight-line move) when evasion does not matter.";
pub const BATCH_PARAMS: &[ParamSpec] = &[
    p("steps", ParamKind::List, false, None),
    p("fast", ParamKind::Bool, false, Some("false")),
];

// ---------------------------------------------------------------------------
// viewport_size, stop_loading

/// pyris: `viewport_size`: `viewport {w}x{h}` (the layout viewport).
pub async fn viewport_size(ctx: &ActionCtx) -> Result<ActionResult, ActionError> {
    let (vw, vh) = main_viewport(&ctx.page).await?;
    Ok(ActionResult::content(format!("viewport {vw}x{vh}")))
}

/// How long `stop_loading` waits for `Runtime.terminateExecution`.
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(2);

/// pyris: `stop_loading`: recover a wedged session without restarting it:
/// `Page.stopLoading`, `Runtime.terminateExecution`, and dismissing a
/// blocking dialog (clearing a manual-mode `pending_dialog`). Direct CDP
/// calls on the active target, no foregrounding.
pub async fn stop_loading(ctx: &ActionCtx) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = (ctx.page.cdp(), ctx.page.session_id());
    let mut done: Vec<String> = Vec::new();
    match send(cdp, "Page.stopLoading", Value::Null, Some(sid)).await {
        Ok(_) => done.push("stopped in-flight navigation".into()),
        Err(e) => done.push(format!("no load to stop ({})", e.type_name)),
    }
    // Bounded: Chrome does not answer terminateExecution while a JS dialog
    // holds the page (measured on Chrome 161: no reply until the dialog
    // closes), which would stall step 3, the dialog dismissal, for the
    // whole command timeout. A busy script answers at once (V8 interrupts
    // it at its next safepoint). A timeout counts as an exception: nothing
    // is reported, as in Pyris.
    if cdp
        .send_timeout("Runtime.terminateExecution", Value::Null, Some(sid), TERMINATE_TIMEOUT)
        .await
        .is_ok()
    {
        done.push("interrupted a hung script".into());
    }
    if send(cdp, "Page.handleJavaScriptDialog", json!({"accept": false}), Some(sid))
        .await
        .is_ok()
    {
        done.push("dismissed a blocking JS dialog".into());
        note_dismissed_by_stop_loading(&ctx.state, &ctx.instance);
    }
    let text = if done.is_empty() {
        "nothing to recover".to_string()
    } else {
        done.join("; ")
    };
    Ok(ActionResult::content(text))
}

// ---------------------------------------------------------------------------
// screenshot

/// `time.monotonic_ns()` (CLOCK_MONOTONIC, as CPython uses on Linux).
pub fn monotonic_ns() -> u128 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes one timespec through a valid pointer.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return 0;
    }
    ts.tv_sec as u128 * 1_000_000_000 + ts.tv_nsec as u128
}

/// browser-use `FileSystem.sanitize_filename`: basename; a name without a
/// dot is returned as is; else spaces become hyphens, anything but
/// `[A-Za-z0-9_\-.()]` and CJK is dropped, hyphen runs collapse, leading and
/// trailing `-`/`.` are stripped (empty becomes `file`), and the extension
/// is lowercased.
pub fn sanitize_filename(file_name: &str) -> String {
    static INVALID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[^a-zA-Z0-9_\-\.\(\)\x{4e00}-\x{9fff}]").unwrap());
    static HYPHENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-{2,}").unwrap());
    let base = file_name.rsplit('/').next().unwrap_or("");
    let Some((name, ext)) = base.rsplit_once('.') else {
        return base.to_string();
    };
    let name = name.replace(' ', "-");
    let name = INVALID.replace_all(&name, "");
    let name = HYPHENS.replace_all(&name, "-");
    let name = name.trim_matches(|c| c == '-' || c == '.');
    let name = if name.is_empty() { "file" } else { name };
    format!("{name}.{}", ext.to_lowercase())
}

/// pyris: the `screenshot` override: ALWAYS persists a file (a
/// collision-proof `screenshot_<monotonic_ns>_<n>.<ext>` when no name is
/// given), served from the live frame store (a JPEG) when one is running,
/// else a fresh capture. An explicitly named `.png` stays a real PNG.
///
/// Live frames come from [`FrameSource::frame_capture`](super::super::traits::FrameSource);
/// the capture and the JPEG->PNG conversion go through the
/// [`CaptureHook`](super::capture_hook::CaptureHook) (WP4). If the hook
/// cannot convert a live JPEG for a `.png` name, a fresh lossless capture
/// is saved instead (without the live-frame note).
pub async fn screenshot(ctx: &ActionCtx, file_name: Option<&str>) -> Result<ActionResult, ActionError> {
    let hook = capture_hook(&ctx.state);
    let live = match &ctx.frames {
        Some(f) => f.frame_capture().await,
        None => None,
    };
    let mut note = String::new();
    let want_png = file_name.is_some_and(|f| !f.is_empty() && f.to_lowercase().ends_with(".png"));
    let mut bytes: Option<Vec<u8>> = None;
    if let Some((data, stamp)) = live {
        let age = stamp.get("age_ms").map(py_str).ok_or_else(|| ActionError::new("KeyError", "'age_ms'"))?;
        if want_png {
            if let Some(png) = hook.to_png_rgb(&data) {
                note = format!(" (live frame, {age}ms old)");
                bytes = Some(png);
            }
        } else {
            note = format!(" (live frame, {age}ms old)");
            bytes = Some(data);
        }
    }
    let bytes = match bytes {
        Some(b) => b,
        None => hook.take_screenshot(ctx).await?,
    };
    let ext = if bytes.starts_with(&[0xff, 0xd8]) { "jpg" } else { "png" };
    let mut name = match file_name.filter(|f| !f.is_empty()) {
        Some(f) => f.to_string(),
        None => format!("screenshot_{}_{}.{ext}", monotonic_ns(), next_shot_seq(ctx)),
    };
    let lower = name.to_lowercase();
    if ![".png", ".jpg", ".jpeg"].iter().any(|e| lower.ends_with(e)) {
        name = format!("{name}.{ext}");
    }
    let name = sanitize_filename(&name);
    std::fs::create_dir_all(&ctx.file_system_dir).map_err(|e| ActionError::new("OSError", e.to_string()))?;
    let path = ctx.file_system_dir.join(&name);
    std::fs::write(&path, &bytes).map_err(|e| ActionError::new("OSError", e.to_string()))?;
    let path_s = path.display().to_string();
    Ok(ActionResult {
        extracted_content: Some(format!("Screenshot saved to {path_s}{note}")),
        long_term_memory: Some(format!("Screenshot saved to {name}. Full path: {path_s}")),
        attachments: vec![path_s],
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------
// evaluate

/// browser-use `Tools._validate_and_fix_javascript(code)`: undo common
/// over-escaping (`\"`, `\\d`, `\\.`) and turn double-quoted XPath /
/// selector arguments into template literals.
pub fn validate_and_fix_javascript(code: &str) -> String {
    static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        vec![
            (Regex::new(r#"\\""#).unwrap(), "\""),
            (Regex::new(r"\\\\([dDsSwWbBnrtfv])").unwrap(), "\\${1}"),
            (Regex::new(r"\\\\([.*+?^$\{\}()|\[\]])").unwrap(), "\\${1}"),
            (Regex::new(r#"document\.evaluate\s*\(\s*"([^"]*)"\s*,"#).unwrap(), "document.evaluate(`${1}`,"),
            (Regex::new(r#"(querySelector(?:All)?)\s*\(\s*"([^"]*)"\s*\)"#).unwrap(), "${1}(`${2}`)"),
            (Regex::new(r#"\.closest\s*\(\s*"([^"]*)"\s*\)"#).unwrap(), ".closest(`${1}`)"),
            (Regex::new(r#"\.matches\s*\(\s*"([^"]*)"\s*\)"#).unwrap(), ".matches(`${1}`)"),
        ]
    });
    let mut s = code.to_string();
    for (re, rep) in RULES.iter() {
        s = re.replace_all(&s, *rep).into_owned();
    }
    s
}

/// `json.dumps(v, ensure_ascii=False)`.
pub fn py_json_unicode(v: &Value) -> String {
    fn esc(out: &mut String, s: &str) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    fn go(out: &mut String, v: &Value) {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) if n.is_f64() => out.push_str(&py_float_str(n.as_f64().unwrap_or(0.0))),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::String(s) => esc(out, s),
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    go(out, x);
                }
                out.push(']');
            }
            Value::Object(o) => {
                out.push('{');
                for (i, (k, x)) in o.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    esc(out, k);
                    out.push_str(": ");
                    go(out, x);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    go(&mut out, v);
    out
}

/// The CDP deadline for `evaluate`'s one command (effectively none).
const EVALUATE_CDP_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// pyris: the `evaluate` override: browser-use's own evaluate, except a
/// thrown error reports `exceptionDetails.exception.description` (the real
/// message and stack) instead of the bare `Uncaught`. Success handling
/// (value text, `data:image` extraction into `metadata.images`, the 20000
/// character cut, the 10000 character memory rule) is browser-use's.
pub async fn evaluate(ctx: &ActionCtx, code: &str) -> Result<ActionResult, ActionError> {
    let validated = validate_and_fix_javascript(code);
    // No CDP-level deadline of its own (an awaited promise may take long):
    // the dispatcher's action timeout bounds it, as in Pyris.
    let r = match ctx
        .page
        .cdp()
        .send_timeout(
            "Runtime.evaluate",
            json!({"expression": validated, "returnByValue": true, "awaitPromise": true}),
            Some(ctx.page.session_id()),
            EVALUATE_CDP_TIMEOUT,
        )
        .await
        .map_err(super::targeting::cdp_error)
    {
        Ok(r) => r,
        Err(e) => {
            return Ok(ActionResult {
                error: Some(format!("Failed to execute JavaScript: {}: {}", e.type_name, e.message)),
                ..Default::default()
            })
        }
    };
    if let Some(ex) = r.get("exceptionDetails").filter(|v| truthy(v)) {
        let desc = ex
            .get("exception")
            .filter(|v| truthy(v))
            .and_then(|e| e.get("description"))
            .filter(|v| truthy(v));
        let detail = match desc {
            Some(d) => py_str(d),
            None => ex.get("text").map(py_str).unwrap_or_else(|| "Unknown error".into()),
        };
        let head: String = validated.chars().take(500).collect();
        let more = if validated.chars().count() > 500 { "..." } else { "" };
        return Ok(ActionResult {
            error: Some(format!(
                "JavaScript Execution Failed:\nJavaScript execution error: {detail}\n\nValidated Code (after quote fixing):\n{head}{more}\n"
            )),
            ..Default::default()
        });
    }
    let empty = Map::new();
    let result = r.get("result").and_then(Value::as_object).unwrap_or(&empty);
    if result.get("wasThrown").is_some_and(truthy) {
        return Ok(ActionResult {
            error: Some(format!("JavaScript code: {code} execution failed (wasThrown=true)")),
            ..Default::default()
        });
    }
    let mut text = match result.get("value") {
        None => "undefined".to_string(),
        Some(Value::Null) => "None".to_string(),
        Some(v @ (Value::Object(_) | Value::Array(_))) => py_json_unicode(v),
        Some(v) => py_str(v),
    };
    static IMAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(data:image/[^;]+;base64,[A-Za-z0-9+/=]+)").unwrap());
    let images: Vec<String> = IMAGE.find_iter(&text).map(|m| m.as_str().to_string()).collect();
    let mut metadata = None;
    if !images.is_empty() {
        metadata = Some(json!({"images": images}));
        for img in &images {
            text = text.replace(img.as_str(), "[Image]");
        }
    }
    if text.chars().count() > 20000 {
        text = format!("{}\n... [Truncated after 20000 characters]", text.chars().take(19950).collect::<String>());
    }
    let len = text.chars().count();
    let memory = if len < 10000 {
        text.clone()
    } else {
        format!("JavaScript executed successfully, result length: {len} characters.")
    };
    Ok(ActionResult {
        extracted_content: Some(text),
        long_term_memory: Some(memory),
        metadata,
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------
// element_bounds, wait_for_visual_change

/// pyris: `element_bounds`: `{x, y, w, h, cx, cy, frame_target_id,
/// frame_id}` (+ `synthetic`, `selector` for a synthetic index): the true
/// border box in viewport px and its unclamped center. Numbers keep the
/// types CDP sent (see the open-item note in the WP3 tests).
pub async fn element_bounds(ctx: &ActionCtx, index: i64) -> Result<ActionResult, ActionError> {
    let synthetic = index >= SYNTHETIC_BASE as i64;
    let node = if synthetic {
        None
    } else {
        Some(node_for_index(ctx.index.as_ref(), index)?)
    };
    let t = resolve_target_ctx(ctx, Some(index), None, None, None, None).await?;
    let b = t
        .box_
        .ok_or_else(|| ActionError::new("TypeError", "'NoneType' object is not subscriptable"))?;
    let entry = if synthetic {
        Some(synthetic_entry(ctx.index.as_ref(), index)?)
    } else {
        None
    };
    let opt = |s: Option<&String>| s.map(|v| json!(v)).unwrap_or(Value::Null);
    let mut payload = json!({
        "x": b.x.to_json(),
        "y": b.y.to_json(),
        "w": b.w.to_json(),
        "h": b.h.to_json(),
        "cx": b.x.add(b.w.half()).to_json(),
        "cy": b.y.add(b.h.half()).to_json(),
        "frame_target_id": opt(node.as_ref().and_then(|n| n.target_id.as_ref())),
        "frame_id": match &entry {
            Some(e) => json!(e.frame_id),
            None => opt(node.as_ref().and_then(|n| n.frame_id.as_ref())),
        },
    });
    if let Some(e) = entry {
        payload["synthetic"] = json!(true);
        payload["selector"] = json!(e.selector);
    }
    Ok(ActionResult::content(py_json(&payload)))
}

/// pyris: `wait_for_visual_change`: block until the average color at a
/// point/region changes by `threshold` (0-255) or `timeout_seconds`
/// (clamped to [0.1, 30]) passes. Fast path: the pushed-frame store
/// (`FrameSource::frame_wait_change`); otherwise a clipped PNG capture loop
/// every `max(20, poll_ms)` ms (the clip is document-absolute, so the scroll
/// offset is added). `{changed, elapsed_ms, before, after}`.
#[allow(clippy::too_many_arguments)]
pub async fn wait_for_visual_change(
    ctx: &ActionCtx,
    index: Option<i64>,
    x: Option<PyNum>,
    y: Option<PyNum>,
    w: PyNum,
    h: PyNum,
    timeout_seconds: PyNum,
    threshold: i64,
    poll_ms: i64,
) -> Result<ActionResult, ActionError> {
    if index.is_none() && (x.is_none() || y.is_none()) {
        return Err(ActionError::value(
            "wait_for_visual_change needs an element \"index\" or explicit \"x\",\"y\"",
        ));
    }
    let t = resolve_target_ctx(ctx, index, x, y, None, None).await?;
    let (cx, cy) = (t.cx, t.cy);
    let (w, h) = (PyNum::py_max(PyNum::Int(1), w), PyNum::py_max(PyNum::Int(1), h));
    let timeout_s = PyNum::py_min(PyNum::py_max(PyNum::Float(0.1), timeout_seconds), PyNum::Int(30)).f();
    let poll_ms = poll_ms.max(20);
    if let Some(fs) = &ctx.frames {
        if let Some(fast) = fs
            .frame_wait_change(cx.f(), cy.f(), w.f(), h.f(), timeout_s, threshold as f64)
            .await
        {
            return Ok(ActionResult::content(py_json(&fast)));
        }
    }
    let (cdp, sid) = (ctx.page.cdp(), ctx.page.session_id());
    let (sx, sy) = scroll_offset(cdp, sid).await?;
    let clip = json!({
        "x": PyNum::py_max(PyNum::Int(0), cx.sub(w.half())).add(sx).to_json(),
        "y": PyNum::py_max(PyNum::Int(0), cy.sub(h.half())).add(sy).to_json(),
        "width": w.to_json(),
        "height": h.to_json(),
        "scale": 1,
    });
    let hook = capture_hook(&ctx.state);
    let sample = || async {
        let r = send(cdp, "Page.captureScreenshot", json!({"format": "png", "clip": clip}), Some(sid)).await?;
        let png = super::super::cdp::decode_base64_field(&r, "data").map_err(|e| ActionError::new("KeyError", e))?;
        hook.mean_rgb(&png)
            .ok_or_else(|| ActionError::new("UnidentifiedImageError", "cannot identify image file"))
    };
    let baseline = sample().await?;
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(timeout_s.max(0.0));
    let mut current = baseline;
    let rounded = |c: [f64; 3]| c.iter().map(|v| py_round_int(*v)).collect::<Vec<i64>>();
    let mut changed = false;
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(poll_ms as u64)).await;
        current = sample().await?;
        let dist = baseline.iter().zip(current.iter()).map(|(a, b)| (a - b).abs()).sum::<f64>() / 3.0;
        if dist >= threshold as f64 {
            changed = true;
            break;
        }
    }
    let elapsed_ms = py_round_int(start.elapsed().as_secs_f64() * 1000.0);
    Ok(ActionResult::content(py_json(&json!({
        "changed": changed,
        "elapsed_ms": elapsed_ms,
        "before": rounded(baseline),
        "after": rounded(current),
    }))))
}

// ---------------------------------------------------------------------------
// batch

/// pyris: `batch`: run `steps` in order through the daemon's step dispatcher
/// (the same path a lone /act takes), aborting on the first failing step.
/// `fast=true` forces `straight=true` on WindMouse actions. A step
/// `timeout` that is truthy is passed through (`None` = the dispatcher's
/// 60 s default). `{ok, steps: [{action, ...body}, ...]}`.
pub async fn batch(ctx: &ActionCtx, steps: &[Value], fast: bool) -> Result<ActionResult, ActionError> {
    let Some(dispatch) = ctx.dispatch.clone() else {
        return Err(ActionError::runtime("batch is unavailable: no step dispatcher was wired up"));
    };
    batch_with(dispatch.as_ref(), steps, fast).await
}

/// The body of [`batch`] against any dispatcher.
pub async fn batch_with(dispatch: &dyn ActDispatch, steps: &[Value], fast: bool) -> Result<ActionResult, ActionError> {
    let mut results: Vec<Value> = Vec::new();
    for step in steps {
        let Value::Object(step) = step else {
            return Err(ActionError::new(
                "AttributeError",
                format!("'{}' object has no attribute 'get'", py_type_name(step)),
            ));
        };
        let name = step.get("action").cloned().unwrap_or(Value::Null);
        if !truthy(&name) {
            results.push(json!({"ok": false, "error": "batch step missing \"action\""}));
            break;
        }
        let mut params = match step.get("params") {
            Some(Value::Object(o)) => o.clone(),
            Some(v) if truthy(v) => {
                return Err(ActionError::new(
                    "TypeError",
                    format!("'{}' object is not a mapping", py_type_name(v)),
                ))
            }
            _ => Map::new(),
        };
        let name_s = py_str(&name);
        if fast && WINDMOUSE_ACTIONS.contains(&name_s.as_str()) {
            params.insert("straight".into(), json!(true));
        }
        let timeout = step.get("timeout").filter(|v| truthy(v)).and_then(py_float);
        let (_status, body) = dispatch.dispatch_single(&name_s, Value::Object(params), timeout).await;
        let mut entry = Map::new();
        entry.insert("action".into(), name);
        let ok = body.get("ok").is_some_and(truthy);
        if let Value::Object(b) = body {
            for (k, v) in b {
                entry.insert(k, v);
            }
        }
        results.push(Value::Object(entry));
        if !ok {
            break;
        }
    }
    let ok = results.len() == steps.len() && results.iter().all(|r| r.get("ok").is_some_and(truthy));
    Ok(ActionResult::content(py_json(&json!({"ok": ok, "steps": results}))))
}

// ---------------------------------------------------------------------------
// Registry glue

macro_rules! run_fn {
    ($name:ident, |$ctx:ident, $a:ident| $body:expr) => {
        fn $name<'a>($ctx: &'a ActionCtx, $a: Args) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
            Box::pin(async move { $body })
        }
    };
}

run_fn!(run_viewport_size, |ctx, _a| viewport_size(ctx).await);
run_fn!(run_stop_loading, |ctx, _a| stop_loading(ctx).await);
run_fn!(run_screenshot, |ctx, a| screenshot(ctx, a.str("file_name")).await);
run_fn!(run_evaluate, |ctx, a| evaluate(ctx, a.required_str("code")).await);
run_fn!(run_element_bounds, |ctx, a| element_bounds(ctx, a.int("index").unwrap_or(0)).await);
run_fn!(run_mouse_move, |ctx, a| {
    mouse_move(ctx, &a.target("x", "y", "index", "frame_id", "selector"), a.bool("straight")).await
});
run_fn!(run_mouse_click, |ctx, a| {
    mouse_click(
        ctx,
        &a.target("x", "y", "index", "frame_id", "selector"),
        a.str("button").unwrap_or("left"),
        a.int("clicks").unwrap_or(1),
        a.bool("straight"),
        a.raw("modifiers"),
    )
    .await
});
run_fn!(run_wait_for_visual_change, |ctx, a| {
    wait_for_visual_change(
        ctx,
        a.int("index"),
        a.float_num("x"),
        a.float_num("y"),
        a.float_num("w").unwrap_or(PyNum::Int(1)),
        a.float_num("h").unwrap_or(PyNum::Int(1)),
        a.float_num("timeout_seconds").unwrap_or(PyNum::Int(10)),
        a.int("threshold").unwrap_or(30),
        a.int("poll_ms").unwrap_or(80),
    )
    .await
});
run_fn!(run_mouse_down, |ctx, a| {
    mouse_down(
        ctx,
        &a.target("x", "y", "index", "frame_id", "selector"),
        a.str("button").unwrap_or("left"),
        a.bool("straight"),
        a.raw("modifiers"),
    )
    .await
});
run_fn!(run_mouse_up, |ctx, a| {
    mouse_up(
        ctx,
        &a.target("x", "y", "index", "frame_id", "selector"),
        a.str("button").unwrap_or("left"),
        a.bool("straight"),
        a.raw("modifiers"),
    )
    .await
});
run_fn!(run_mouse_drag, |ctx, a| {
    mouse_drag(
        ctx,
        &a.target("x1", "y1", "index1", "frame_id1", "selector1"),
        &a.target("x2", "y2", "index2", "frame_id2", "selector2"),
        a.int("steps").unwrap_or(12),
        a.bool("straight"),
        a.raw("modifiers"),
    )
    .await
});
run_fn!(run_drag_native, |ctx, a| {
    drag_native(
        ctx,
        &a.target("x1", "y1", "index1", "frame_id1", "selector1"),
        &a.target("x2", "y2", "index2", "frame_id2", "selector2"),
        a.int("steps").unwrap_or(10),
    )
    .await
});
run_fn!(run_mouse_hold, |ctx, a| {
    mouse_hold(
        ctx,
        a.float_num("seconds").unwrap_or(PyNum::Float(1.0)),
        &a.target("x", "y", "index", "frame_id", "selector"),
        a.str("button").unwrap_or("left"),
        a.bool("straight"),
        a.raw("modifiers"),
    )
    .await
});
run_fn!(run_mouse_wheel, |ctx, a| {
    mouse_wheel(
        ctx,
        a.required_int("x"),
        a.required_int("y"),
        a.int_num("dx").unwrap_or(PyNum::Int(0)),
        a.int_num("dy").unwrap_or(PyNum::Int(0)),
    )
    .await
});
run_fn!(run_touch_swipe, |ctx, a| {
    touch_swipe(
        ctx,
        a.required_int("x1"),
        a.required_int("y1"),
        a.required_int("x2"),
        a.required_int("y2"),
        a.int("steps").unwrap_or(8),
    )
    .await
});
run_fn!(run_touch_tap, |ctx, a| touch_tap(ctx, a.int_num("x"), a.int_num("y"), a.int("index")).await);
run_fn!(run_key_press, |ctx, a| {
    key_press(
        ctx,
        a.required_str("key"),
        a.raw("modifiers"),
        a.str("frame_id"),
        a.str("selector"),
        a.f64("hold_ms"),
        a.f64("release_ms").unwrap_or(20.0),
    )
    .await
});
run_fn!(run_type_paced, |ctx, a| {
    type_paced(
        ctx,
        a.required_str("text"),
        a.f64("cps").unwrap_or(20.0),
        a.f64("jitter_pct").unwrap_or(25.0),
        a.str("frame_id"),
        a.str("selector"),
    )
    .await
});
run_fn!(run_key_hold, |ctx, a| {
    key_hold(
        ctx,
        a.required_str("key"),
        a.float_num("seconds").unwrap_or(PyNum::Float(1.0)),
        a.str("frame_id"),
        a.str("selector"),
    )
    .await
});
run_fn!(run_key_down, |ctx, a| {
    key_down(ctx, a.required_str("key"), a.raw("modifiers"), a.str("frame_id"), a.str("selector")).await
});
run_fn!(run_key_up, |ctx, a| key_up(ctx, a.required_str("key"), a.str("frame_id"), a.str("selector")).await);
run_fn!(run_dialog_mode, |ctx, a| dialog_mode(ctx, a.required_str("mode")));
run_fn!(run_resolve_dialog, |ctx, a| {
    let accept = a.raw("accept").map(truthy).unwrap_or(true);
    resolve_dialog(ctx, accept, a.str("text")).await
});
run_fn!(run_batch, |ctx, a| {
    let steps: Vec<Value> = a.raw("steps").and_then(Value::as_array).cloned().unwrap_or_default();
    batch(ctx, &steps, a.bool("fast")).await
});

fn entry(name: &'static str, description: &'static str, params: &'static [ParamSpec], run: RunFn) -> Arc<dyn Action> {
    Arc::new(PyrisAction {
        name,
        description,
        params,
        terminates_sequence: false,
        run,
    })
}

/// pyris: the registry entries `make_tools` adds, in registration order
/// (24). `evaluate` is the only one with `terminates_sequence`.
pub fn pyris_actions() -> Vec<Arc<dyn Action>> {
    vec![
        entry("viewport_size", VIEWPORT_SIZE_DESCRIPTION, VIEWPORT_SIZE_PARAMS, run_viewport_size),
        entry("stop_loading", STOP_LOADING_DESCRIPTION, STOP_LOADING_PARAMS, run_stop_loading),
        entry("screenshot", SCREENSHOT_DESCRIPTION, SCREENSHOT_PARAMS, run_screenshot),
        Arc::new(PyrisAction {
            name: "evaluate",
            description: EVALUATE_DESCRIPTION,
            params: EVALUATE_PARAMS,
            terminates_sequence: true,
            run: run_evaluate,
        }),
        entry("element_bounds", ELEMENT_BOUNDS_DESCRIPTION, ELEMENT_BOUNDS_PARAMS, run_element_bounds),
        entry("mouse_move", MOUSE_MOVE_DESCRIPTION, MOUSE_MOVE_PARAMS, run_mouse_move),
        entry("mouse_click", MOUSE_CLICK_DESCRIPTION, MOUSE_CLICK_PARAMS, run_mouse_click),
        entry(
            "wait_for_visual_change",
            WAIT_FOR_VISUAL_CHANGE_DESCRIPTION,
            WAIT_FOR_VISUAL_CHANGE_PARAMS,
            run_wait_for_visual_change,
        ),
        entry("mouse_down", MOUSE_DOWN_DESCRIPTION, MOUSE_DOWN_PARAMS, run_mouse_down),
        entry("mouse_up", MOUSE_UP_DESCRIPTION, MOUSE_UP_PARAMS, run_mouse_up),
        entry("mouse_drag", MOUSE_DRAG_DESCRIPTION, MOUSE_DRAG_PARAMS, run_mouse_drag),
        entry("drag_native", DRAG_NATIVE_DESCRIPTION, DRAG_NATIVE_PARAMS, run_drag_native),
        entry("mouse_hold", MOUSE_HOLD_DESCRIPTION, MOUSE_HOLD_PARAMS, run_mouse_hold),
        entry("mouse_wheel", MOUSE_WHEEL_DESCRIPTION, MOUSE_WHEEL_PARAMS, run_mouse_wheel),
        entry("touch_swipe", TOUCH_SWIPE_DESCRIPTION, TOUCH_SWIPE_PARAMS, run_touch_swipe),
        entry("touch_tap", TOUCH_TAP_DESCRIPTION, TOUCH_TAP_PARAMS, run_touch_tap),
        entry("key_press", KEY_PRESS_DESCRIPTION, KEY_PRESS_PARAMS, run_key_press),
        entry("type_paced", TYPE_PACED_DESCRIPTION, TYPE_PACED_PARAMS, run_type_paced),
        entry("key_hold", KEY_HOLD_DESCRIPTION, KEY_HOLD_PARAMS, run_key_hold),
        entry("key_down", KEY_DOWN_DESCRIPTION, KEY_DOWN_PARAMS, run_key_down),
        entry("key_up", KEY_UP_DESCRIPTION, KEY_UP_PARAMS, run_key_up),
        entry("dialog_mode", DIALOG_MODE_DESCRIPTION, DIALOG_MODE_PARAMS, run_dialog_mode),
        entry("resolve_dialog", RESOLVE_DIALOG_DESCRIPTION, RESOLVE_DIALOG_PARAMS, run_resolve_dialog),
        entry("batch", BATCH_DESCRIPTION, BATCH_PARAMS, run_batch),
    ]
}

/// The registry names in registration order.
pub const PYRIS_ACTION_NAMES: &[&str] = &[
    "viewport_size",
    "stop_loading",
    "screenshot",
    "evaluate",
    "element_bounds",
    "mouse_move",
    "mouse_click",
    "wait_for_visual_change",
    "mouse_down",
    "mouse_up",
    "mouse_drag",
    "drag_native",
    "mouse_hold",
    "mouse_wheel",
    "touch_swipe",
    "touch_tap",
    "key_press",
    "type_paced",
    "key_hold",
    "key_down",
    "key_up",
    "dialog_mode",
    "resolve_dialog",
    "batch",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::traits::FakeDispatch;

    #[test]
    fn registry_order_and_flags() {
        let a = pyris_actions();
        let names: Vec<&str> = a.iter().map(|x| x.name()).collect();
        assert_eq!(names, PYRIS_ACTION_NAMES);
        assert_eq!(a.len(), 24);
        let term: Vec<&str> = a.iter().filter(|x| x.terminates_sequence()).map(|x| x.name()).collect();
        assert_eq!(term, vec!["evaluate"]);
        assert!(VIEWPORT_SIZE_DESCRIPTION.starts_with("Report viewport size in pixels"));
        assert!(EVALUATE_DESCRIPTION.contains("not just \"Uncaught\""));
        let click: Vec<&str> = MOUSE_CLICK_PARAMS.iter().map(|p| p.name).collect();
        assert_eq!(
            click,
            vec!["x", "y", "button", "clicks", "index", "frame_id", "selector", "straight", "modifiers"]
        );
    }

    #[test]
    fn args_coerce_like_pydantic() {
        let m = |v: Value| v.as_object().unwrap().clone();
        let a = Args::new("key_hold", KEY_HOLD_PARAMS, m(json!({"key": "a", "seconds": 2}))).unwrap();
        assert_eq!(a.float_num("seconds"), Some(PyNum::Float(2.0)));
        let a = Args::new("wait_for_visual_change", WAIT_FOR_VISUAL_CHANGE_PARAMS, m(json!({"x": 1, "y": 2}))).unwrap();
        assert_eq!(a.float_num("w"), Some(PyNum::Int(1)), "defaults stay as declared");
        assert_eq!(a.float_num("x"), Some(PyNum::Float(1.0)));
        let a = Args::new("mouse_click", MOUSE_CLICK_PARAMS, m(json!({"x": 5.0, "y": "7", "straight": "yes"}))).unwrap();
        assert_eq!((a.int("x"), a.int("y"), a.bool("straight")), (Some(5), Some(7), true));
        let e = Args::new("mouse_click", MOUSE_CLICK_PARAMS, m(json!({"x": 5.5}))).err().unwrap();
        assert!(e.message.starts_with("Invalid parameters {'x': 5.5} for action mouse_click:"), "{e}");
        assert!(Args::new("key_press", KEY_PRESS_PARAMS, Map::new()).is_err());
    }

    #[test]
    fn sanitize_like_browser_use() {
        assert_eq!(sanitize_filename("my shot.PNG"), "my-shot.png");
        assert_eq!(sanitize_filename("../x/a<b>c.jpg"), "abc.jpg");
        assert_eq!(sanitize_filename("noext"), "noext");
        assert_eq!(sanitize_filename("--.png"), "file.png");
        assert_eq!(sanitize_filename("a  -- b.Jpeg"), "a-b.jpeg");
        assert_eq!(sanitize_filename("截图.png"), "截图.png");
    }

    #[test]
    fn js_fixer_like_browser_use() {
        assert_eq!(validate_and_fix_javascript(r#"document.querySelector("a[href=\"x\"]")"#), "document.querySelector(\"a[href=\"x\"]\")");
        assert_eq!(validate_and_fix_javascript(r##"document.querySelector("#q")"##), "document.querySelector(`#q`)");
        assert_eq!(validate_and_fix_javascript(r"/\\d+\\./"), r"/\d+\./");
        assert_eq!(
            validate_and_fix_javascript(r#"document.evaluate("//a", document, null)"#),
            "document.evaluate(`//a`, document, null)"
        );
        assert_eq!(validate_and_fix_javascript(r#"el.closest( "div" )"#), "el.closest(`div`)");
        assert_eq!(validate_and_fix_javascript(r#"el.matches("p.x")"#), "el.matches(`p.x`)");
    }

    #[test]
    fn json_unicode() {
        assert_eq!(py_json_unicode(&json!({"a": "é\n\u{1}", "b": [1, 2.0, null, true]})), "{\"a\": \"é\\n\\u0001\", \"b\": [1, 2.0, null, true]}");
    }

    #[tokio::test]
    async fn batch_steps() {
        let d = FakeDispatch::default();
        let steps = vec![
            json!({"action": "mouse_move", "params": {"x": 1, "y": 2, "straight": false}}),
            json!({"action": "key_press", "params": {"key": "a"}, "timeout": 5}),
        ];
        let r = batch_with(&d, &steps, true).await.unwrap();
        assert_eq!(
            r.extracted_content.unwrap(),
            r#"{"ok": true, "steps": [{"action": "mouse_move", "ok": true}, {"action": "key_press", "ok": true}]}"#
        );
        let calls = d.calls.lock().unwrap().clone();
        assert_eq!(calls[0].1, json!({"x": 1, "y": 2, "straight": true}));
        assert_eq!(calls[0].2, None);
        assert_eq!(calls[1].2, Some(5.0));
        let d = FakeDispatch::default();
        let r = batch_with(&d, &[json!({"params": {}}), json!({"action": "x"})], false).await.unwrap();
        assert_eq!(
            r.extracted_content.unwrap(),
            r#"{"ok": false, "steps": [{"ok": false, "error": "batch step missing \"action\""}]}"#
        );
        let d = FakeDispatch {
            reply: Some((500, json!({"ok": false, "error": "RuntimeError: boom"}))),
            ..Default::default()
        };
        let r = batch_with(&d, &[json!({"action": "a"}), json!({"action": "b"})], false).await.unwrap();
        assert_eq!(
            r.extracted_content.unwrap(),
            r#"{"ok": false, "steps": [{"action": "a", "ok": false, "error": "RuntimeError: boom"}]}"#
        );
        assert_eq!(d.calls.lock().unwrap().len(), 1);
    }
}
