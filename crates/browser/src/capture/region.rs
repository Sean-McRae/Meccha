//! `_capture_region(req)`, shared by /shot and /decode: clip /
//! clip_index resolution, `quality=` JPEG, the document-absolute clip fix,
//! and the blank check with alternates for full-viewport captures.

use super::{blank, browser_exc, py_float_parse, py_int_parse, CaptureLinks};
use crate::cdp::decode_base64_field;
use crate::dispatch::{Request, Response};
use crate::session::Page;
use crate::traits::ActionError;
use serde_json::{json, Value};

/// A capture's region, viewport CSS px: `(x, y, w, h)`.
pub type Clip = [f64; 4];

/// What `_capture_region` returns: the capture, or a 400 for a bad param.
#[derive(Debug)]
pub enum Region {
    Captured {
        data: Vec<u8>,
        /// The raw `clip` string, or `index <raw clip_index>`.
        clip_desc: Option<String>,
        blank: bool,
        clip: Option<Clip>,
    },
    Invalid(Response),
}

/// `(window.scrollX, window.scrollY)`,
/// `(0, 0)` when the answer does not parse. CDP errors propagate.
pub async fn scroll_offset(page: &Page) -> Result<(f64, f64), ActionError> {
    let r = page
        .send(
            "Runtime.evaluate",
            json!({"expression": "JSON.stringify([window.scrollX, window.scrollY])", "returnByValue": true}),
        )
        .await
        .map_err(browser_exc)?;
    let parsed = r
        .pointer("/result/value")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Vec<f64>>(s).ok())
        .filter(|v| v.len() == 2);
    Ok(parsed.map(|v| (v[0], v[1])).unwrap_or((0.0, 0.0)))
}

/// browser-use `take_screenshot()`: `Page.captureScreenshot {"format":
/// "png", "captureBeyondViewport": false}` on the focused tab.
pub async fn take_screenshot(page: &Page) -> Result<Vec<u8>, ActionError> {
    let r = page
        .send(
            "Page.captureScreenshot",
            json!({"format": "png", "captureBeyondViewport": false}),
        )
        .await
        .map_err(browser_exc)?;
    decode_base64_field(&r, "data").map_err(|_| ActionError::new("Exception", "Screenshot failed - no data returned"))
}

/// `Page.captureScreenshot(params)` -> decoded bytes (`KeyError: 'data'`
/// when Chrome answers without it).
pub(super) async fn capture(page: &Page, params: Value) -> Result<Vec<u8>, ActionError> {
    let r = page.send("Page.captureScreenshot", params).await.map_err(browser_exc)?;
    decode_base64_field(&r, "data").map_err(|_| ActionError::new("KeyError", "'data'"))
}

/// `x, y, w, h = (float(v) for v in clip.split(','))`.
pub fn parse_clip(raw: &str) -> Option<Clip> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut out = [0.0; 4];
    for (o, p) in out.iter_mut().zip(parts) {
        *o = py_float_parse(p)?;
    }
    Some(out)
}

/// The longest side of a picture of a whole page.
const WHOLE: f64 = 2_000.0;

/// `full`: the page beyond what is in view, all of it or the part `clip`
/// names in places on the page. Its size, and the part to take.
async fn whole(page: &Page, req: &Request) -> Result<Option<([f64; 2], Clip)>, ActionError> {
    if !super::shot::query_flag(req, "full") {
        return Ok(None);
    }
    let m = page.send("Page.getLayoutMetrics", json!({})).await.map_err(browser_exc)?;
    let side = |k: &str| m.pointer(&format!("/cssContentSize/{k}")).and_then(Value::as_f64).unwrap_or(1.0).max(1.0);
    let (w, h) = (side("width"), side("height"));
    let part = req.query_get("clip").and_then(parse_clip).map_or([0.0, 0.0, w, h], |[x, y, pw, ph]| {
        let (x, y) = (x.clamp(0.0, w - 1.0), y.clamp(0.0, h - 1.0));
        [x, y, pw.clamp(1.0, w - x), ph.clamp(1.0, h - y)]
    });
    Ok(Some(([w, h], part)))
}

/// What to say of a picture of the page beyond the view, `scale` of its size.
fn whole_told([w, h]: [f64; 2], part: Clip, scale: f64) -> String {
    let all = part == [0.0, 0.0, w, h];
    let what = if all { format!("the whole page, {w:.0}x{h:.0}") } else { format!("a part of the whole page, which is {w:.0}x{h:.0}") };
    if scale >= 0.995 {
        return what;
    }
    let example = json!({"full": true, "clip": format!("{:.0},{:.0},{:.0},{:.0}", part[0], part[1], part[2].min(WHOLE), part[3].min(WHOLE))});
    format!("{what}, at {scale:.2} of its size. In full size part by part: shot{example} (clip counts from the top left of the page)")
}

pub async fn capture_region(page: &Page, links: &CaptureLinks, req: &Request) -> Result<Region, ActionError> {
    let mut clip_desc = None;
    let full = whole(page, req).await?;
    let clip: Option<Clip> = if let Some((_, [x, y, w, h])) = full {
        let (sx, sy) = scroll_offset(page).await?;
        Some([x - sx, y - sy, w, h])
    } else if let Some(raw) = req.query_get("clip_index") {
        let index = py_int_parse(raw).ok_or_else(|| {
            ActionError::value(format!(
                "invalid literal for int() with base 10: {}",
                crate::pyfmt::py_repr_str(raw)
            ))
        })?;
        let resolver = links.resolver().ok_or_else(|| {
            ActionError::value(format!(
                "stale index {index}: not in the current selector map. Call /state to refresh the index, then retry."
            ))
        })?;
        let b = resolver.resolve_index(page, index).await?;
        clip_desc = Some(format!("index {raw}"));
        Some(b)
    } else if let Some(raw) = req.query_get("clip") {
        match parse_clip(raw) {
            Some(c) => {
                clip_desc = Some(raw.to_string());
                Some(c)
            }
            None => {
                return Ok(Region::Invalid(Response::json(
                    400,
                    json!({"error": "clip must be x,y,w,h"}),
                )))
            }
        }
    } else {
        None
    };
    let mut zoom = super::shot::parse_scale(req.query_get("scale"));
    if let Some((_, [_, _, w, h])) = full {
        zoom = zoom.min(WHOLE / w.max(h));
    }
    let mut quality = None;
    if let Some(q) = req.query_get("quality").filter(|q| !q.is_empty()) {
        match py_int_parse(q) {
            Some(v) => quality = Some(v.clamp(1, 100)),
            None => {
                return Ok(Region::Invalid(Response::json(
                    400,
                    json!({"error": "quality must be an integer 1-100"}),
                )))
            }
        }
    }
    let mut fmt = match quality {
        Some(q) => json!({"format": "jpeg", "quality": q}),
        None => json!({"format": "png"}),
    };
    let data = if let Some([x, y, w, h]) = clip {
        // The clip is viewport space; Page.captureScreenshot's is
        // document-absolute (silently wrong captures on a scrolled page,
        // confirmed live 2026-10-26).
        let (sx, sy) = scroll_offset(page).await?;
        fmt["clip"] = json!({
            "x": x + sx,
            "y": y + sy,
            "width": py_max1(w),
            "height": py_max1(h),
            // Chrome draws the region larger: text stays sharp, where
            // enlarging the finished picture only makes bigger pixels.
            "scale": zoom,
        });
        if let Some((size, part)) = full {
            fmt["captureBeyondViewport"] = json!(true);
            clip_desc = Some(whole_told(size, part, zoom));
        }
        capture(page, fmt).await?
    } else if quality.is_some() {
        capture(page, fmt).await?
    } else {
        take_screenshot(page).await?
    };
    let mut blank = blank::is_blank(&data);
    let mut data = data;
    if blank && clip.is_none() {
        (data, blank) = blank::alt_captures(Some(page), data).await;
    }
    Ok(Region::Captured {
        data,
        clip_desc,
        blank,
        clip,
    })
}

/// Python `max(1, v)`: `1` unless `v > 1` (a NaN stays 1).
fn py_max1(v: f64) -> Value {
    if v > 1.0 {
        json!(v)
    } else {
        json!(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_of_the_whole_page_says_how_to_see_it_in_full() {
        assert_eq!(whole_told([1280.0, 900.0], [0.0, 0.0, 1280.0, 900.0], 1.0), "the whole page, 1280x900");
        let said = whole_told([1280.0, 9000.0], [0.0, 0.0, 1280.0, 9000.0], 2.0 / 9.0);
        assert!(said.starts_with("the whole page, 1280x9000, at 0.22 of its size.") && said.contains(r#"shot{"full":true,"clip":"0,0,1280,2000"}"#), "{said}");
        assert!(whole_told([1280.0, 9000.0], [0.0, 2000.0, 1280.0, 2000.0], 1.0).starts_with("a part of the whole page"));
    }

    #[test]
    fn clip_parsing_matches_python_float_unpacking() {
        assert_eq!(parse_clip("10,20,300,200"), Some([10.0, 20.0, 300.0, 200.0]));
        assert_eq!(parse_clip(" 1.5, 2 ,3,4"), Some([1.5, 2.0, 3.0, 4.0]));
        assert_eq!(parse_clip("1,2,3"), None);
        assert_eq!(parse_clip("1,2,3,4,5"), None);
        assert_eq!(parse_clip("a,b,c,d"), None);
        assert_eq!(parse_clip(""), None);
        assert_eq!(py_max1(0.5), json!(1));
        assert_eq!(py_max1(20.0), json!(20.0));
    }
}
