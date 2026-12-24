//! `GET /align` (B §8.4): the horizontal offset where a template (a slider
//! puzzle piece) best matches inside a background image: a 1-D sliding
//! window, weighted mean absolute difference per channel, no
//! normalisation. Sums follow numpy's own order (pairwise summation in
//! 8192-element blocks), so scores, their rounding and tie order match
//! Pyris to the bit.

use super::diff::safe_shot_path;
use super::img::{self, Pixels};
use super::{links, py_int_parse};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Request, Response};
use crate::browser::pyfmt::py_round;
use crate::browser::traits::ActionError;
use serde_json::{json, Value};

/// numpy `pairwise_sum_DOUBLE` (`PW_BLOCKSIZE` 128, 8-way unrolled).
fn pairwise(a: &[f64]) -> f64 {
    let n = a.len();
    if n < 8 {
        let mut r = 0.0;
        for v in a {
            r += v;
        }
        r
    } else if n <= 128 {
        let mut r = [a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]];
        let mut i = 8;
        while i < n - (n % 8) {
            for j in 0..8 {
                r[j] += a[i + j];
            }
            i += 8;
        }
        let mut res = ((r[0] + r[1]) + (r[2] + r[3])) + ((r[4] + r[5]) + (r[6] + r[7]));
        while i < n {
            res += a[i];
            i += 1;
        }
        res
    } else {
        let mut n2 = n / 2;
        n2 -= n2 % 8;
        pairwise(&a[..n2]) + pairwise(&a[n2..])
    }
}

/// `ndarray.sum()` of a contiguous float64 array: pairwise sums of
/// consecutive 8192-element buffers, accumulated from 0.
pub fn np_sum(a: &[f64]) -> f64 {
    let mut acc = 0.0;
    for chunk in a.chunks(8192) {
        acc += pairwise(chunk);
    }
    acc
}

/// The match score of the template at every `x` in `[x_min, x_max]`:
/// `sum(|A[y0:y0+bh, x:x+bw] - B| * weight) / (denom * 3)`.
pub fn scores(
    a: &Pixels,
    b_rgb: &Pixels,
    alpha: Option<&[u8]>,
    y0: usize,
    x_min: usize,
    x_max: usize,
) -> Vec<(usize, f64)> {
    let (bw, bh) = (b_rgb.width as usize, b_rgb.height as usize);
    let aw = a.width as usize;
    let weight: Vec<f64> = match alpha {
        Some(al) => al.iter().map(|v| *v as f64 / 255.0).collect(),
        None => vec![1.0; bw * bh],
    };
    let denom = match alpha {
        Some(_) => np_sum(&weight).max(1.0),
        None => (bh * bw) as f64,
    };
    let mut buf = vec![0f64; bh * bw * 3];
    let mut out = Vec::with_capacity(x_max.saturating_sub(x_min) + 1);
    for x in x_min..=x_max {
        let mut i = 0;
        for r in 0..bh {
            let arow = &a.data[((y0 + r) * aw + x) * 3..((y0 + r) * aw + x + bw) * 3];
            let brow = &b_rgb.data[r * bw * 3..(r + 1) * bw * 3];
            for c in 0..bw {
                let w = weight[r * bw + c];
                for k in 0..3 {
                    buf[i] = (arow[c * 3 + k] as f64 - brow[c * 3 + k] as f64).abs() * w;
                    i += 1;
                }
            }
        }
        out.push((x, np_sum(&buf) / (denom * 3.0)));
    }
    out
}

/// pyris: `align(req)`: `GET /align?img_a=&img_b=&y0=0&x_min=0&x_max=aw-bw`.
/// A transparent template's alpha weights the score (cut-out pieces match
/// on their opaque core). No session needed.
pub async fn align(state: std::sync::Arc<DaemonState>, req: Request) -> Result<Response, ActionError> {
    let bad = |msg: String| Ok(Response::json(400, json!({"error": msg})));
    let (raw_a, raw_b) = match (req.query_get("img_a"), req.query_get("img_b")) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => (a.to_string(), b.to_string()),
        _ => return bad("img_a and img_b (file paths) are required".into()),
    };
    let project = links(&state).project_dir();
    let roots = [state.paths.data_dir.as_path(), project.as_path()];
    let (Some(path_a), Some(path_b)) = (safe_shot_path(&raw_a, &roots), safe_shot_path(&raw_b, &roots)) else {
        return bad("img_a/img_b must resolve under this daemon's data or project dir".into());
    };
    if !path_a.is_file() || !path_b.is_file() {
        return bad("img_a or img_b does not exist on disk".into());
    }
    let exc = |e: img::ImgError| ActionError::new(e.type_name, e.message);
    // The background is NOT flattened: transparent pixels keep their stored
    // colour (Pyris's `convert('RGB')`).
    let im_a = img::open_path(&path_a).map_err(exc)?.rgb();
    let b_raw = img::open_path(&path_b).map_err(exc)?;
    let has_alpha = b_raw.has_alpha();
    let b_rgb = b_raw.rgb();
    let alpha: Option<Vec<u8>> = has_alpha.then(|| b_raw.rgba().data.as_chunks::<4>().0.iter().map(|p| p[3]).collect());
    let y0 = py_int_parse(req.query_get("y0").unwrap_or("0"))
        .map(|v| v.max(0))
        .unwrap_or(0);
    let (bw, bh) = (b_rgb.width as i64, b_rgb.height as i64);
    let (aw, ah) = (im_a.width as i64, im_a.height as i64);
    if bw > aw || y0 + bh > ah {
        return bad(format!(
            "img_b ({bw}x{bh}) at y0={y0} does not fit inside img_a ({aw}x{ah})"
        ));
    }
    let x_min = py_int_parse(req.query_get("x_min").unwrap_or("0"))
        .map(|v| v.max(0))
        .unwrap_or(0);
    let x_max = req
        .query_get("x_max")
        .map(|q| py_int_parse(q).unwrap_or(aw - bw))
        .unwrap_or(aw - bw)
        .min(aw - bw);
    if x_max < x_min {
        return bad("empty search range (x_max < x_min)".into());
    }
    let mut s = scores(
        &im_a,
        &b_rgb,
        alpha.as_deref(),
        y0 as usize,
        x_min as usize,
        x_max as usize,
    );
    // Python's sort is stable: equal scores keep the smaller x first.
    s.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let (best_x, best) = s[0];
    let runners_up: Vec<Value> = s
        .iter()
        .skip(1)
        .take(5)
        .map(|(x, sc)| json!({"x": x, "score": py_round(*sc, 2)}))
        .collect();
    Ok(Response::ok(json!({
        "ok": true,
        "x": best_x,
        "score": py_round(best, 2),
        "y0": y0,
        "search_range": {"x_min": x_min, "x_max": x_max},
        "runners_up": runners_up,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numpy_summation_order() {
        // numpy 1.26: np.arange(1, 20001, dtype=float) / 7.0 .sum()
        let v: Vec<f64> = (1..=20000).map(|i| i as f64 / 7.0).collect();
        assert_eq!(np_sum(&v), 28572857.14285715);
        assert_eq!(np_sum(&[]), 0.0);
        assert_eq!(np_sum(&[1.5, 2.5]), 4.0);
    }

    #[test]
    fn exact_match_scores_zero_and_ties_keep_the_smaller_x() {
        let mut bg = Pixels::filled(300, 100, &[40, 40, 40]);
        for y in 20..60 {
            for x in 177..217 {
                let i = (y * 300 + x) * 3;
                bg.data[i..i + 3].copy_from_slice(&[200, 30, 30]);
            }
        }
        let piece = Pixels::filled(40, 40, &[200, 30, 30]);
        let mut s = scores(&bg, &piece, None, 20, 0, 260);
        s.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        assert_eq!(s[0], (177, 0.0));
        assert!(s[1..6].iter().all(|(_, v)| *v > 0.0));
    }
}
