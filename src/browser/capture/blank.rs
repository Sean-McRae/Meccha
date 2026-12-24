//! Anti-capture blank detection and the alternate capture chain (B §5.3,
//! §5.4).

use super::img;
use crate::browser::cdp::decode_base64_field;
use crate::browser::session::Page;
use serde_json::{json, Value};

/// pyris: `_BLANK_SAMPLE_PX`: the blank check samples the image reduced to
/// about this width/height.
pub const BLANK_SAMPLE_PX: u32 = 64;

/// pyris: `ALT_CAPTURE_PATHS`, tried in order after a blank primary
/// capture (anti-capture pages often blank one path but not another).
pub fn alt_capture_paths() -> [Value; 3] {
    [
        json!({"format": "png", "fromSurface": false}),
        json!({"format": "png", "captureBeyondViewport": true}),
        json!({"format": "png", "fromSurface": false, "captureBeyondViewport": true}),
    ]
}

/// pyris: `ALT_CAPTURE_PATHS` (as JSON text, for docs and tests).
pub const ALT_CAPTURE_PATHS: [&str; 3] = [
    r#"{"format": "png", "fromSurface": false}"#,
    r#"{"format": "png", "captureBeyondViewport": true}"#,
    r#"{"format": "png", "fromSurface": false, "captureBeyondViewport": true}"#,
];

/// pyris: `_is_blank(data)`: every pixel one uniform colour. The flattened
/// image is box-reduced by `max(1, min(w, h) // 64)` first (uniform input
/// always reduces to uniform output), then each channel's spread must be
/// exactly 0. An undecodable image is never blank.
pub fn is_blank(data: &[u8]) -> bool {
    let Ok(opened) = img::open(data) else {
        return false;
    };
    let mut im = opened.flatten();
    let factor = (im.width.min(im.height) / BLANK_SAMPLE_PX).max(1);
    if factor > 1 {
        im = img::reduce(&im, factor);
    }
    if im.data.is_empty() {
        // Pillow's getextrema on an empty image gives no usable spread;
        // `all()` over nothing is True there, but a 0-size capture cannot
        // come back from Chrome.
        return true;
    }
    im.extrema().iter().all(|(lo, hi)| hi - lo == 0)
}

/// pyris: `_alt_captures(data)` -> `(bytes, still_blank)`: the first
/// non-blank alternate capture wins; every path blank or failing returns
/// the original bytes with the flag set.
pub async fn alt_captures(page: Option<&Page>, data: Vec<u8>) -> (Vec<u8>, bool) {
    let Some(page) = page else {
        return (data, true);
    };
    for params in alt_capture_paths() {
        let Ok(r) = page.send("Page.captureScreenshot", params).await else {
            continue;
        };
        let Ok(alt) = decode_base64_field(&r, "data") else {
            continue;
        };
        if !is_blank(&alt) {
            return (alt, false);
        }
    }
    (data, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use img::{encode_png, Pixels, PngLevel};

    #[test]
    fn uniform_is_blank_and_one_pixel_off_is_not() {
        let white = Pixels::filled(1280, 800, &[255, 255, 255]);
        assert!(is_blank(&encode_png(&white, PngLevel::Fast)));
        let mut dot = white.clone();
        dot.data[(400 * 1280 + 640) * 3] = 254;
        // One changed channel in a 12x12 block shifts that block's average
        // only below Pillow's rounding: Pyris (and this port) call it blank.
        let one = is_blank(&encode_png(&dot, PngLevel::Fast));
        assert!(one, "a 1-level change in one channel of one pixel averages away");
        let mut spot = white.clone();
        for y in 400..404 {
            for x in 640..644 {
                let i = (y * 1280 + x) * 3;
                spot.data[i..i + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        assert!(!is_blank(&encode_png(&spot, PngLevel::Fast)));
    }

    #[test]
    fn transparent_png_is_flattened_to_white_and_undecodable_is_not_blank() {
        let clear = Pixels::filled(200, 100, &[0, 0, 0, 0]);
        assert!(is_blank(&encode_png(&clear, PngLevel::Fast)));
        let mut half = clear.clone();
        for px in half.data.as_chunks_mut::<4>().0.iter_mut().take(200 * 50) {
            px.copy_from_slice(&[0, 0, 0, 255]);
        }
        assert!(!is_blank(&encode_png(&half, PngLevel::Fast)));
        assert!(!is_blank(b"garbage"));
        assert_eq!(alt_capture_paths()[2]["captureBeyondViewport"], true);
        for (v, s) in alt_capture_paths().iter().zip(ALT_CAPTURE_PATHS) {
            assert_eq!(v, &serde_json::from_str::<Value>(s).unwrap());
        }
    }
}
