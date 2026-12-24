//! `_safe_shot_path` (the /diff and /align trust boundary),
//! `_connected_components` and `GET /diff` (B §8.1-§8.3).

use super::img::{self, Filter, Pixels};
use super::shot::monotonic_ns;
use super::{links, py_int_parse};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Request, Response};
use crate::browser::traits::ActionError;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// pyris: `_DIFF_MAX_CHANGED_PIXELS`: above this, region labelling is skipped.
pub const DIFF_MAX_CHANGED_PIXELS: usize = 500_000;

/// `os.path.expanduser`: a leading `~` or `~/` becomes `$HOME`.
pub fn expanduser(raw: &str) -> PathBuf {
    if raw == "~" || raw.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| dirs::home_dir().map(|h| h.into_os_string())) {
            let rest = raw.trim_start_matches('~').trim_start_matches('/');
            let home = PathBuf::from(home);
            return if rest.is_empty() { home } else { home.join(rest) };
        }
    }
    PathBuf::from(raw)
}

/// `os.path.realpath(p)` (non-strict): symlinks resolved component by
/// component, missing components kept as written, `..` applied after
/// resolution, relative paths against the working directory.
pub fn realpath(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(p)
    };
    let mut seen = HashSet::new();
    join_realpath(PathBuf::from("/"), &abs, &mut seen)
}

fn join_realpath(mut path: PathBuf, rest: &Path, seen: &mut HashSet<PathBuf>) -> PathBuf {
    let mut comps = rest.components().peekable();
    while let Some(c) = comps.next() {
        match c {
            Component::RootDir | Component::Prefix(_) => path = PathBuf::from("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            Component::Normal(name) => {
                let candidate = path.join(name);
                let is_link = std::fs::symlink_metadata(&candidate)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);
                if !is_link {
                    path = candidate;
                    continue;
                }
                if !seen.insert(candidate.clone()) {
                    // A symlink loop: Python returns the path unresolved.
                    let mut out = candidate;
                    for r in comps {
                        out.push(r.as_os_str());
                    }
                    return out;
                }
                match std::fs::read_link(&candidate) {
                    Ok(target) => path = join_realpath(path, &target, seen),
                    Err(_) => path = candidate,
                }
            }
        }
    }
    path
}

/// pyris: `_safe_shot_path(raw)`: the resolved path when it lies under the
/// data dir or the project dir (or is one of them), else `None`. Stops
/// /diff and /align from reading arbitrary files.
pub fn safe_shot_path(raw: &str, roots: &[&Path]) -> Option<PathBuf> {
    let resolved = realpath(&expanduser(raw));
    let r = resolved.to_string_lossy().into_owned();
    for root in roots {
        let root = realpath(root).to_string_lossy().into_owned();
        if r == root || r.starts_with(&format!("{root}/")) {
            return Some(resolved);
        }
    }
    None
}

/// One changed region: `{x, y, w, h, area}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffRegion {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub area: usize,
}

/// pyris: `_connected_components(mask, min_area)`: 4-connected components of
/// the set cells, those with at least `min_area` cells, largest first.
/// Ties keep discovery order; seeds are taken in row-major order (Python's
/// order there is its set iteration order: arbitrary, not contractual).
pub fn connected_components(mask: &[bool], width: usize, height: usize, min_area: usize) -> Vec<DiffRegion> {
    let mut seen = vec![false; mask.len()];
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    for seed in 0..mask.len() {
        if !mask[seed] || seen[seed] {
            continue;
        }
        seen[seed] = true;
        stack.push(seed);
        let (mut x0, mut y0, mut x1, mut y1, mut area) = (usize::MAX, usize::MAX, 0, 0, 0);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % width, i / width);
            area += 1;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            let mut visit = |j: usize| {
                if mask[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if y + 1 < height {
                visit(i + width);
            }
            if y > 0 {
                visit(i - width);
            }
            if x + 1 < width {
                visit(i + 1);
            }
            if x > 0 {
                visit(i - 1);
            }
        }
        if area >= min_area {
            regions.push(DiffRegion {
                x: x0,
                y: y0,
                w: x1 - x0 + 1,
                h: y1 - y0 + 1,
                area,
            });
        }
    }
    regions.sort_by_key(|r| std::cmp::Reverse(r.area));
    regions
}

/// The per-pixel change mask: max over RGB of `|a - b|` >= `threshold`.
pub fn change_mask(a: &Pixels, b: &Pixels, threshold: u8) -> Vec<bool> {
    a.data
        .as_chunks::<3>()
        .0
        .iter()
        .zip(b.data.as_chunks::<3>().0.iter())
        .map(|(p, q)| {
            let d = p[0].abs_diff(q[0]).max(p[1].abs_diff(q[1])).max(p[2].abs_diff(q[2]));
            d >= threshold
        })
        .collect()
}

fn open_flat(path: &Path) -> Result<Pixels, ActionError> {
    img::open_path(path)
        .map(|o| o.flatten())
        .map_err(|e| ActionError::new(e.type_name, e.message))
}

/// pyris: `diff(req)`: `GET /diff?shot_a=&shot_b=&threshold=24&min_area=16`.
/// Pure image math on two files under the data or project dir; no session
/// needed. Writes `DATA_DIR/diff_<monotonic_ns>.png` (image A with a red
/// box round every region) on every call.
pub async fn diff(state: std::sync::Arc<DaemonState>, req: Request) -> Result<Response, ActionError> {
    let bad = |msg: &str| Ok(Response::json(400, json!({"error": msg})));
    let (raw_a, raw_b) = match (req.query_get("shot_a"), req.query_get("shot_b")) {
        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => (a.to_string(), b.to_string()),
        _ => return bad("shot_a and shot_b (file paths) are required"),
    };
    let project = links(&state).project_dir();
    let roots = [state.paths.data_dir.as_path(), project.as_path()];
    let (Some(path_a), Some(path_b)) = (safe_shot_path(&raw_a, &roots), safe_shot_path(&raw_b, &roots)) else {
        return bad("shot_a/shot_b must resolve under this daemon's data or project dir");
    };
    if !path_a.is_file() || !path_b.is_file() {
        return bad("shot_a or shot_b does not exist on disk");
    }
    let threshold = py_int_parse(req.query_get("threshold").unwrap_or("24"))
        .map(|t| t.clamp(1, 255))
        .unwrap_or(24) as u8;
    let min_area = py_int_parse(req.query_get("min_area").unwrap_or("16"))
        .map(|m| m.max(1))
        .unwrap_or(16) as usize;
    let im_a = open_flat(&path_a)?;
    let mut im_b = open_flat(&path_b)?;
    let resized = (im_b.width, im_b.height) != (im_a.width, im_a.height);
    if resized {
        im_b = img::resample(&im_b, im_a.width, im_a.height, Filter::Bicubic);
    }
    let (w, h) = (im_a.width as usize, im_a.height as usize);
    let mask = change_mask(&im_a, &im_b, threshold);
    let changed_pixels = mask.iter().filter(|m| **m).count();
    let truncated = changed_pixels > DIFF_MAX_CHANGED_PIXELS;
    let regions = if truncated {
        Vec::new()
    } else {
        connected_components(&mask, w, h, min_area)
    };
    let mut overlay = im_a.clone();
    for r in &regions {
        img::draw_rectangle(
            &mut overlay,
            [r.x as f64, r.y as f64, (r.x + r.w) as f64, (r.y + r.h) as f64],
            &[255, 0, 0],
            false,
            3,
        );
    }
    let heat_path = state.paths.data_dir.join(format!("diff_{}.png", monotonic_ns()));
    let _ = std::fs::create_dir_all(&state.paths.data_dir);
    std::fs::write(&heat_path, img::encode_png(&overlay, img::PngLevel::Default))
        .map_err(|e| ActionError::new("OSError", e.to_string()))?;
    let mut out = Map::new();
    out.insert("ok".into(), Value::Bool(true));
    out.insert("changed_pixels".into(), json!(changed_pixels));
    out.insert("total_pixels".into(), json!(w * h));
    out.insert(
        "regions".into(),
        Value::Array(
            regions
                .iter()
                .map(|r| json!({"x": r.x, "y": r.y, "w": r.w, "h": r.h, "area": r.area}))
                .collect(),
        ),
    );
    out.insert(
        "heatmap_path".into(),
        Value::String(heat_path.to_string_lossy().into_owned()),
    );
    out.insert("threshold".into(), json!(threshold));
    out.insert("min_area".into(), json!(min_area));
    let mut note = String::new();
    if resized {
        note = format!(
            "shot_b resized from its own size to match shot_a ({}x{})",
            im_a.width, im_a.height
        );
    }
    if truncated {
        if !note.is_empty() {
            note.push(' ');
        }
        note.push_str(&format!(
            "changed_pixels ({changed_pixels}) exceeds {DIFF_MAX_CHANGED_PIXELS}; region labeling skipped (the two images are likely unrelated or one is blank) -- regions is empty, check changed_pixels/total_pixels instead."
        ));
    }
    if !note.is_empty() {
        out.insert("note".into(), Value::String(note));
    }
    Ok(Response::ok(Value::Object(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_four_connected_filtered_and_largest_first() {
        // 0 1 2 3 4 5
        // # # . . # .
        // # . . . . #
        // . . # # . #
        #[rustfmt::skip]
        let cells = [
            1, 1, 0, 0, 1, 0,
            1, 0, 0, 0, 0, 1,
            0, 0, 1, 1, 0, 1,
        ];
        let mask: Vec<bool> = cells.iter().map(|c| *c == 1).collect();
        let r = connected_components(&mask, 6, 3, 1);
        assert_eq!(
            r,
            vec![
                DiffRegion {
                    x: 0,
                    y: 0,
                    w: 2,
                    h: 2,
                    area: 3
                },
                DiffRegion {
                    x: 5,
                    y: 1,
                    w: 1,
                    h: 2,
                    area: 2
                },
                DiffRegion {
                    x: 2,
                    y: 2,
                    w: 2,
                    h: 1,
                    area: 2
                },
                DiffRegion {
                    x: 4,
                    y: 0,
                    w: 1,
                    h: 1,
                    area: 1
                },
            ]
        );
        assert_eq!(connected_components(&mask, 6, 3, 3).len(), 1);
    }

    #[test]
    fn trust_boundary_resolves_symlinks_and_dotdot() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let outside = root.path().join("outside.png");
        std::fs::write(&outside, b"x").unwrap();
        std::fs::write(data.join("in.png"), b"x").unwrap();
        let roots = [data.as_path()];
        let ok = safe_shot_path(data.join("in.png").to_str().unwrap(), &roots);
        assert_eq!(ok, Some(realpath(&data.join("in.png"))));
        assert!(safe_shot_path(data.join("../outside.png").to_str().unwrap(), &roots).is_none());
        assert!(safe_shot_path("/etc/passwd", &roots).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, data.join("link.png")).unwrap();
            assert!(
                safe_shot_path(data.join("link.png").to_str().unwrap(), &roots).is_none(),
                "a symlink out of the data dir is refused"
            );
        }
        // A sibling whose name merely starts with the root's is outside.
        let sib = root.path().join("data2");
        std::fs::create_dir_all(&sib).unwrap();
        assert!(safe_shot_path(sib.join("x.png").to_str().unwrap(), &roots).is_none());
        assert_eq!(safe_shot_path(data.to_str().unwrap(), &roots), Some(realpath(&data)));
    }

    #[test]
    fn mask_uses_max_channel_delta() {
        let a = Pixels::filled(2, 1, &[10, 10, 10]);
        let mut b = a.clone();
        b.data[3..6].copy_from_slice(&[10, 34, 10]);
        assert_eq!(change_mask(&a, &b, 24), vec![false, true]);
        assert_eq!(change_mask(&a, &b, 25), vec![false, false]);
    }
}
