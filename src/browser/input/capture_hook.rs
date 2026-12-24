//! The capture seam for the `screenshot` override and the
//! `wait_for_visual_change` capture loop. WP4 owns capture and image
//! handling; this module only defines the small trait those two actions call
//! through, plus a self-contained default so they work before WP4 lands:
//!
//! - `take_screenshot`: browser-use's `take_screenshot(full_page=False)`,
//!   `Page.captureScreenshot {format: png, captureBeyondViewport: false}` on
//!   the focused page.
//! - `to_png_rgb`: Pyris's `Image.open(b).convert('RGB').save(PNG,
//!   compress_level=1)` for a live JPEG frame saved under a `.png` name.
//!   The default cannot decode JPEG and answers `None`; `screenshot` then
//!   takes a fresh lossless capture instead (see its doc).
//! - `mean_rgb`: the per-channel mean of `Image.open(png).convert('RGB')`.
//!   The default decodes the 8-bit non-interlaced PNGs Chrome produces.
//!
//! WP4 registers its implementation with [`set_capture_hook`].

use super::super::cdp::decode_base64_field;
use super::super::daemon_state::DaemonState;
use super::super::traits::{ActionCtx, ActionError};
use super::targeting::send;
use futures_util::future::BoxFuture;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// What `screenshot` and `wait_for_visual_change` need from capture.
pub trait CaptureHook: Send + Sync {
    /// browser-use `take_screenshot(full_page=False)`: viewport image bytes.
    fn take_screenshot<'a>(&'a self, ctx: &'a ActionCtx) -> BoxFuture<'a, Result<Vec<u8>, ActionError>>;
    /// The image re-encoded as an RGB PNG; `None` when it cannot be decoded.
    fn to_png_rgb(&self, image: &[u8]) -> Option<Vec<u8>>;
    /// Mean (R, G, B) over all pixels; `None` when it cannot be decoded.
    fn mean_rgb(&self, image: &[u8]) -> Option<[f64; 3]>;
}

/// The built-in [`CaptureHook`] (CDP capture, PNG-only decoding).
pub struct DefaultCapture;

impl CaptureHook for DefaultCapture {
    fn take_screenshot<'a>(&'a self, ctx: &'a ActionCtx) -> BoxFuture<'a, Result<Vec<u8>, ActionError>> {
        Box::pin(async move {
            let r = send(
                ctx.page.cdp(),
                "Page.captureScreenshot",
                json!({"format": "png", "captureBeyondViewport": false}),
                Some(ctx.page.session_id()),
            )
            .await?;
            if r.get("data").is_none() {
                return Err(ActionError::new("Exception", "Screenshot failed - no data returned"));
            }
            decode_base64_field(&r, "data").map_err(|e| ActionError::new("Error", e))
        })
    }

    fn to_png_rgb(&self, image: &[u8]) -> Option<Vec<u8>> {
        // Already a PNG: keep it (the only input the default can read).
        image.starts_with(PNG_SIG).then(|| image.to_vec())
    }

    fn mean_rgb(&self, image: &[u8]) -> Option<[f64; 3]> {
        png_mean_rgb(image)
    }
}

#[derive(Default)]
struct Slot(Mutex<Option<Arc<dyn CaptureHook>>>);

/// Register the capture implementation (WP4) for this daemon.
pub fn set_capture_hook(state: &DaemonState, hook: Arc<dyn CaptureHook>) {
    *state.ext::<Slot>().0.lock().unwrap() = Some(hook);
}

/// The registered hook, else [`DefaultCapture`].
pub fn capture_hook(state: &DaemonState) -> Arc<dyn CaptureHook> {
    state
        .ext::<Slot>()
        .0
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| Arc::new(DefaultCapture))
}

const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Decode an 8-bit, non-interlaced PNG (gray, RGB, palette, gray+alpha,
/// RGBA) to RGB pixels, alpha dropped as PIL's `convert('RGB')` does.
pub fn png_to_rgb(data: &[u8]) -> Option<(u32, u32, Vec<[u8; 3]>)> {
    let mut rest = data.strip_prefix(PNG_SIG)?;
    let (mut w, mut h, mut ctype, mut depth, mut interlace) = (0u32, 0u32, 0u8, 0u8, 0u8);
    let mut idat = Vec::new();
    let mut palette: Vec<[u8; 3]> = Vec::new();
    while rest.len() >= 12 {
        let len = u32::from_be_bytes(rest[0..4].try_into().ok()?) as usize;
        let kind = &rest[4..8];
        let body = rest.get(8..8 + len)?;
        match kind {
            b"IHDR" if len >= 13 => {
                w = u32::from_be_bytes(body[0..4].try_into().ok()?);
                h = u32::from_be_bytes(body[4..8].try_into().ok()?);
                depth = body[8];
                ctype = body[9];
                interlace = body[12];
            }
            b"PLTE" => palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        rest = rest.get(12 + len..)?;
    }
    if depth != 8 || interlace != 0 || w == 0 || h == 0 {
        return None;
    }
    let channels: usize = match ctype {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let stride = w as usize * channels;
    if raw.len() < (stride + 1) * h as usize {
        return None;
    }
    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let mut out = Vec::with_capacity(w as usize * h as usize);
    for row in 0..h as usize {
        let line = &raw[row * (stride + 1)..(row + 1) * (stride + 1)];
        let filter = line[0];
        cur.copy_from_slice(&line[1..]);
        for i in 0..stride {
            let a = if i >= channels { cur[i - channels] } else { 0 };
            let b = prev[i];
            let c = if i >= channels { prev[i - channels] } else { 0 };
            let add = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => {
                    let p = a as i16 + b as i16 - c as i16;
                    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return None,
            };
            cur[i] = cur[i].wrapping_add(add);
        }
        for px in cur.chunks_exact(channels) {
            out.push(match ctype {
                0 | 4 => [px[0], px[0], px[0]],
                3 => *palette.get(px[0] as usize)?,
                _ => [px[0], px[1], px[2]],
            });
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    Some((w, h, out))
}

/// Mean RGB of a PNG (`sum(c[i]) / n` per channel, as Pyris computes it).
pub fn png_mean_rgb(data: &[u8]) -> Option<[f64; 3]> {
    let (_, _, px) = png_to_rgb(data)?;
    let n = px.len().max(1) as f64;
    let mut sum = [0u64; 3];
    for p in &px {
        for i in 0..3 {
            sum[i] += p[i] as u64;
        }
    }
    Some([sum[0] as f64 / n, sum[1] as f64 / n, sum[2] as f64 / n])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny PNG encoder for the decoder test (filter 0 rows).
    fn encode(w: u32, h: u32, ctype: u8, rows: &[Vec<u8>], filters: &[u8]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffffu32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8], body: &[u8]) {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let mut kb = kind.to_vec();
            kb.extend_from_slice(body);
            out.extend_from_slice(&kb);
            out.extend_from_slice(&crc32(&kb).to_be_bytes());
        }
        let mut out = PNG_SIG.to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, ctype, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        let mut raw = Vec::new();
        for (r, f) in rows.iter().zip(filters) {
            raw.push(*f);
            raw.extend_from_slice(r);
        }
        chunk(&mut out, b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn decodes_rgba_and_filters() {
        // 2x2 RGBA: red, green / blue, white. Row 2 uses the Sub filter.
        let r1 = vec![255, 0, 0, 255, 0, 255, 0, 128];
        // Sub-filtered: second pixel stored as delta from the first.
        let r2 = vec![0, 0, 255, 255, 255, 255, 0, 0];
        let png = encode(2, 2, 6, &[r1, r2], &[0, 1]);
        let (w, h, px) = png_to_rgb(&png).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(px, vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]]);
        assert_eq!(png_mean_rgb(&png).unwrap(), [127.5, 127.5, 127.5]);
        assert!(png_to_rgb(b"\xff\xd8not a png").is_none());
        assert!(DefaultCapture.to_png_rgb(b"\xff\xd8jpeg").is_none());
        assert_eq!(DefaultCapture.to_png_rgb(&png).unwrap(), png);
    }
}
