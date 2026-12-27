//! The outlines of the shapes Office draws, as SVG paths.

use crate::xml::El;
use std::collections::HashMap;
use std::f64::consts::PI;

/// An outline in pixels.
pub struct Outline {
    pub path: String,
    /// Where text goes: left, top, right, bottom, in pixels from each side.
    pub inset: [f64; 4],
    /// A line, which has no inside to fill.
    pub open: bool,
    /// Whether the shape is the one named, or a box in its place.
    pub known: bool,
}

fn poly(points: &[(f64, f64)], w: f64, h: f64) -> String {
    let list: Vec<String> = points.iter().map(|(x, y)| format!("{:.2} {:.2}", x * w, y * h)).collect();
    format!("M{}Z", list.join("L"))
}

fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64, back: bool) -> String {
    let way = if back { 0 } else { 1 };
    format!("M{:.2} {cy:.2}A{rx:.2} {ry:.2} 0 1 {way} {:.2} {cy:.2}A{rx:.2} {ry:.2} 0 1 {way} {:.2} {cy:.2}Z", cx - rx, cx + rx, cx - rx)
}

/// A point of an ellipse in the box, by its angle clockwise from the right.
fn on(w: f64, h: f64, deg: f64) -> (f64, f64) {
    let a = deg * PI / 180.0;
    // Office gives the angle of the ray, not that of the ellipse.
    let t = (a.sin() * w).atan2(a.cos() * h);
    (w / 2.0 + w / 2.0 * t.cos(), h / 2.0 + h / 2.0 * t.sin())
}

fn sweep(from: f64, to: f64) -> f64 {
    let s = (to - from).rem_euclid(360.0);
    if s == 0.0 { 360.0 } else { s }
}

/// Corners cut round (`r` > 0) or straight, by corner from the top left.
fn corners(w: f64, h: f64, cut: [f64; 4], round: bool) -> String {
    let [a, b, c, d] = cut;
    let arc = |r: f64, x: f64, y: f64| if round && r > 0.0 { format!("A{r:.2} {r:.2} 0 0 1 {x:.2} {y:.2}") } else { format!("L{x:.2} {y:.2}") };
    format!("M{a:.2} 0L{:.2} 0{}L{w:.2} {:.2}{}L{d:.2} {h:.2}{}L0 {a:.2}{}Z", w - b, arc(b, w, b), h - c, arc(c, w - c, h), arc(d, 0.0, h - d), arc(a, a, 0.0))
}

fn star(points: usize, inner: f64, w: f64, h: f64) -> String {
    let list: Vec<(f64, f64)> = (0..points * 2)
        .map(|i| {
            let (a, r) = (-PI / 2.0 + PI * i as f64 / points as f64, if i % 2 == 0 { 0.5 } else { 0.5 * inner });
            (0.5 + r * a.cos(), 0.5 + r * a.sin())
        })
        .collect();
    poly(&list, w, h)
}

fn regular(points: usize, w: f64, h: f64) -> String {
    let list: Vec<(f64, f64)> = (0..points).map(|i| -PI / 2.0 + 2.0 * PI * i as f64 / points as f64).map(|a| (0.5 + 0.5 * a.cos(), 0.5 + 0.5 * a.sin())).collect();
    poly(&list, w, h)
}

/// The outline `spPr` names, in a box of this size.
pub fn outline(props: Option<&El>, w: f64, h: f64) -> Outline {
    let custom = props.and_then(|p| p.child("custGeom"));
    if let Some(path) = custom.and_then(|c| drawn(c, w, h)) {
        return Outline { path, inset: [0.0; 4], open: false, known: true };
    }
    let preset = props.and_then(|p| p.child("prstGeom"));
    let name = preset.and_then(|p| p.get("prst")).unwrap_or("rect");
    let given: HashMap<&str, f64> = preset
        .and_then(|p| p.child("avLst"))
        .into_iter()
        .flat_map(|l| l.children("gd"))
        .filter_map(|g| Some((g.get("name")?, g.get("fmla")?.strip_prefix("val ")?.trim().parse::<f64>().ok()?)))
        .collect();
    let adj = |n: usize, usual: f64| {
        let v = given.get(format!("adj{n}").as_str()).or_else(|| if n == 1 { given.get("adj") } else { None });
        *v.unwrap_or(&usual) / 100_000.0
    };
    let s = w.min(h);
    let p = |list: &[(f64, f64)]| poly(list, w, h);
    let (mut open, mut known, mut inset) = (false, true, [0.0; 4]);
    let path = match name {
        "rect" | "flowChartProcess" | "actionButtonBlank" | "textBox" | "flowChartInternalStorage" | "flowChartPredefinedProcess" | "bevel" | "frame" => {
            let mut path = p(&[(0., 0.), (1., 0.), (1., 1.), (0., 1.)]);
            if name == "frame" {
                let t = adj(1, 12500.) * s;
                path += &format!("M{t:.2} {t:.2}V{:.2}H{:.2}V{t:.2}Z", h - t, w - t);
            }
            path
        }
        "roundRect" | "flowChartAlternateProcess" => {
            let r = adj(1, 16667.).clamp(0., 0.5) * s;
            inset = [r * 0.29; 4];
            corners(w, h, [r; 4], true)
        }
        "round1Rect" => corners(w, h, [0., adj(1, 16667.) * s, 0., 0.], true),
        "round2SameRect" => {
            let (a, b) = (adj(1, 16667.) * s, adj(2, 0.) * s);
            corners(w, h, [a, a, b, b], true)
        }
        "round2DiagRect" => {
            let (a, b) = (adj(1, 16667.) * s, adj(2, 0.) * s);
            corners(w, h, [a, b, a, b], true)
        }
        "snip1Rect" | "flowChartPunchedCard" => corners(w, h, if name == "snip1Rect" { [0., adj(1, 16667.) * s, 0., 0.] } else { [0.2 * s, 0., 0., 0.] }, false),
        "snip2SameRect" => {
            let (a, b) = (adj(1, 16667.) * s, adj(2, 0.) * s);
            corners(w, h, [a, a, b, b], false)
        }
        "snip2DiagRect" => {
            let (a, b) = (adj(1, 0.) * s, adj(2, 16667.) * s);
            corners(w, h, [a, b, a, b], false)
        }
        "flowChartTerminator" => corners(w, h, [s / 2.; 4], true),
        "ellipse" | "flowChartConnector" | "flowChartOr" | "flowChartSummingJunction" => {
            inset = [w * 0.146, h * 0.146, w * 0.146, h * 0.146];
            ellipse(w / 2., h / 2., w / 2., h / 2., false)
        }
        "donut" => {
            let t = adj(1, 25000.) * s;
            inset = [w * 0.146, h * 0.146, w * 0.146, h * 0.146];
            ellipse(w / 2., h / 2., w / 2., h / 2., false) + &ellipse(w / 2., h / 2., (w / 2. - t).max(0.), (h / 2. - t).max(0.), true)
        }
        "triangle" | "flowChartExtract" => {
            let a = adj(1, 50000.);
            inset = [w * a / 2., h * 0.5, w * (1. - a) / 2., 0.];
            p(&[(a, 0.), (1., 1.), (0., 1.)])
        }
        "flowChartMerge" => p(&[(0., 0.), (1., 0.), (0.5, 1.)]),
        "rtTriangle" => {
            inset = [w * 0.083, h * 0.583, w * 0.417, h * 0.083];
            p(&[(0., 0.), (1., 1.), (0., 1.)])
        }
        "diamond" | "flowChartDecision" => {
            inset = [w / 4., h / 4., w / 4., h / 4.];
            p(&[(0.5, 0.), (1., 0.5), (0.5, 1.), (0., 0.5)])
        }
        "parallelogram" | "flowChartInputOutput" => {
            let a = if name == "parallelogram" { adj(1, 25000.) * s / w } else { 0.2 };
            inset = [w * a, 0., w * a, 0.];
            p(&[(a, 0.), (1., 0.), (1. - a, 1.), (0., 1.)])
        }
        "trapezoid" => {
            let a = adj(1, 25000.) * s / w;
            inset = [w * a * 0.67, h * 0.2, w * a * 0.67, 0.];
            p(&[(a, 0.), (1. - a, 0.), (1., 1.), (0., 1.)])
        }
        "flowChartManualOperation" => p(&[(0., 0.), (1., 0.), (0.8, 1.), (0.2, 1.)]),
        "flowChartManualInput" => p(&[(0., 0.2), (1., 0.), (1., 1.), (0., 1.)]),
        "pentagon" => regular(5, w, h),
        "hexagon" | "flowChartPreparation" => {
            let a = if name == "hexagon" { adj(1, 25000.) * s / w } else { 0.2 };
            inset = [w * a * 0.6, h * 0.1, w * a * 0.6, h * 0.1];
            p(&[(a, 0.), (1. - a, 0.), (1., 0.5), (1. - a, 1.), (a, 1.), (0., 0.5)])
        }
        "heptagon" => regular(7, w, h),
        "octagon" => {
            let a = adj(1, 29289.) * s;
            inset = [a / 2.; 4];
            corners(w, h, [a; 4], false)
        }
        "decagon" => regular(10, w, h),
        "dodecagon" => regular(12, w, h),
        "star4" => star(4, adj(1, 12500.) * 2. * 1.41, w, h),
        "star5" => {
            inset = [w * 0.31, h * 0.38, w * 0.31, h * 0.24];
            star(5, 0.382, w, h)
        }
        "star6" => star(6, 0.577, w, h),
        "star7" => star(7, 0.69, w, h),
        "star8" | "star10" | "star12" | "star16" | "star24" | "star32" | "irregularSeal1" | "irregularSeal2" => {
            inset = [w * 0.2, h * 0.2, w * 0.2, h * 0.2];
            known = name.starts_with("star");
            star(name.trim_start_matches("star").parse().unwrap_or(12), adj(1, 37500.) * 2., w, h)
        }
        "plus" | "mathPlus" | "flowChartOffpageConnector" => {
            if name == "flowChartOffpageConnector" {
                p(&[(0., 0.), (1., 0.), (1., 0.8), (0.5, 1.), (0., 0.8)])
            } else {
                let (x, y) = if name == "plus" { (adj(1, 25000.) * s / w, adj(1, 25000.) * s / h) } else { (0.38, 0.38) };
                p(&[(x, 0.), (1. - x, 0.), (1. - x, y), (1., y), (1., 1. - y), (1. - x, 1. - y), (1. - x, 1.), (x, 1.), (x, 1. - y), (0., 1. - y), (0., y), (x, y)])
            }
        }
        "mathMinus" => p(&[(0.13, 0.38), (0.87, 0.38), (0.87, 0.62), (0.13, 0.62)]),
        "mathEqual" => p(&[(0.13, 0.2), (0.87, 0.2), (0.87, 0.44), (0.13, 0.44)]) + &p(&[(0.13, 0.56), (0.87, 0.56), (0.87, 0.8), (0.13, 0.8)]),
        "rightArrow" | "leftArrow" | "notchedRightArrow" | "stripedRightArrow" => {
            let (t, d) = ((1. - adj(1, 50000.)) / 2., (adj(2, 50000.) * s / w).min(1.));
            let mut list = vec![(0., t), (1. - d, t), (1. - d, 0.), (1., 0.5), (1. - d, 1.), (1. - d, 1. - t), (0., 1. - t)];
            if name == "notchedRightArrow" {
                list.push((d * (0.5 - t), 0.5));
            }
            if name == "leftArrow" {
                list.iter_mut().for_each(|q| q.0 = 1. - q.0);
                inset = [w * d / 2., h * t, 0., h * t];
            } else {
                inset = [0., h * t, w * d / 2., h * t];
            }
            p(&list)
        }
        "downArrow" | "upArrow" => {
            let (t, d) = ((1. - adj(1, 50000.)) / 2., (adj(2, 50000.) * s / h).min(1.));
            let mut list = vec![(t, 0.), (t, 1. - d), (0., 1. - d), (0.5, 1.), (1., 1. - d), (1. - t, 1. - d), (1. - t, 0.)];
            inset = [w * t, 0., w * t, h * d / 2.];
            if name == "upArrow" {
                list.iter_mut().for_each(|q| q.1 = 1. - q.1);
                inset.swap(1, 3);
            }
            p(&list)
        }
        "leftRightArrow" => {
            let (t, d) = ((1. - adj(1, 50000.)) / 2., (adj(2, 50000.) * s / w).min(0.5));
            inset = [w * d / 2., h * t, w * d / 2., h * t];
            p(&[(0., 0.5), (d, 0.), (d, t), (1. - d, t), (1. - d, 0.), (1., 0.5), (1. - d, 1.), (1. - d, 1. - t), (d, 1. - t), (d, 1.)])
        }
        "upDownArrow" => {
            let (t, d) = ((1. - adj(1, 50000.)) / 2., (adj(2, 50000.) * s / h).min(0.5));
            p(&[(0.5, 0.), (1., d), (1. - t, d), (1. - t, 1. - d), (1., 1. - d), (0.5, 1.), (0., 1. - d), (t, 1. - d), (t, d), (0., d)])
        }
        "chevron" => {
            let d = (adj(1, 50000.) * s / w).min(1.);
            inset = [w * d.min(0.45), 0., w * d.min(0.45), 0.];
            p(&[(0., 0.), (1. - d, 0.), (1., 0.5), (1. - d, 1.), (0., 1.), (d, 0.5)])
        }
        "homePlate" => {
            let d = (adj(1, 50000.) * s / w).min(1.);
            inset = [0., 0., w * d / 2., 0.];
            p(&[(0., 0.), (1. - d, 0.), (1., 0.5), (1. - d, 1.), (0., 1.)])
        }
        "wedgeRectCallout" | "wedgeRoundRectCallout" | "wedgeEllipseCallout" => {
            let (x, y) = (0.5 + adj(1, -20833.), 0.5 + adj(2, 62500.));
            let (dx, dy) = (x - 0.5, y - 0.5);
            let tail = if dx.abs() * h.max(1.) > dy.abs() * h.max(1.) && dx.abs() > dy.abs() {
                let side = if dx < 0. { 0.02 } else { 0.98 };
                [(side, 0.4), (x, y), (side, 0.6)]
            } else {
                let (side, at) = (if dy < 0. { 0.02 } else { 0.98 }, if dx < 0. { 0.3 } else { 0.7 });
                [(at - 0.1, side), (x, y), (at + 0.1, side)]
            };
            let body = match name {
                "wedgeRectCallout" => p(&[(0., 0.), (1., 0.), (1., 1.), (0., 1.)]),
                "wedgeRoundRectCallout" => corners(w, h, [0.16667 * s; 4], true),
                _ => {
                    inset = [w * 0.146, h * 0.146, w * 0.146, h * 0.146];
                    ellipse(w / 2., h / 2., w / 2., h / 2., false)
                }
            };
            // The tail runs the same way round, so that both are filled.
            let area = (tail[1].0 - tail[0].0) * (tail[2].1 - tail[0].1) - (tail[2].0 - tail[0].0) * (tail[1].1 - tail[0].1);
            let tail = if area < 0. { [tail[2], tail[1], tail[0]] } else { tail };
            body + &p(&tail)
        }
        "arc" | "chord" | "pie" | "blockArc" => {
            let usual = match name {
                "arc" => (16_200_000., 0.),
                "chord" => (2_700_000., 16_200_000.),
                "pie" => (0., 16_200_000.),
                _ => (10_800_000., 0.),
            };
            let deg = |n: usize, u: f64| adj(n, u) * 100_000. / 60_000.;
            let (from, to) = (deg(1, usual.0), deg(2, usual.1));
            let ((x0, y0), (x1, y1), large) = (on(w, h, from), on(w, h, to), (sweep(from, to) > 180.) as u8);
            let curve = format!("M{x0:.2} {y0:.2}A{:.2} {:.2} 0 {large} 1 {x1:.2} {y1:.2}", w / 2., h / 2.);
            match name {
                "arc" => {
                    open = true;
                    curve
                }
                "chord" => curve + "Z",
                "pie" => format!("{curve}L{:.2} {:.2}Z", w / 2., h / 2.),
                _ => {
                    let t = adj(3, 25000.) * s;
                    let (iw, ih) = ((w - 2. * t).max(0.), (h - 2. * t).max(0.));
                    let ((a, b), (c, d)) = (on(iw, ih, to), on(iw, ih, from));
                    format!("{curve}L{:.2} {:.2}A{:.2} {:.2} 0 {large} 0 {:.2} {:.2}Z", a + t, b + t, iw / 2., ih / 2., c + t, d + t)
                }
            }
        }
        "line" | "straightConnector1" => {
            open = true;
            format!("M0 0L{w:.2} {h:.2}")
        }
        "bentConnector2" => {
            open = true;
            format!("M0 0H{w:.2}V{h:.2}")
        }
        "bentConnector3" | "bentConnector4" | "bentConnector5" => {
            open = true;
            format!("M0 0H{:.2}V{h:.2}H{w:.2}", w * adj(1, 50000.))
        }
        "curvedConnector2" => {
            open = true;
            format!("M0 0Q{w:.2} 0 {w:.2} {h:.2}")
        }
        "curvedConnector3" | "curvedConnector4" | "curvedConnector5" => {
            open = true;
            let x = w * adj(1, 50000.);
            format!("M0 0C{x:.2} 0 {x:.2} 0 {x:.2} {:.2}C{x:.2} {h:.2} {x:.2} {h:.2} {w:.2} {h:.2}", h / 2.)
        }
        "leftBracket" | "rightBracket" | "bracketPair" | "leftBrace" | "rightBrace" | "bracePair" => {
            open = true;
            let r = (if name.contains("race") { adj(1, 8333.) } else { adj(1, 8333.) } * s).min(w / 2.).min(h / 4.);
            let bracket = |x: f64, d: f64| format!("M{:.2} 0Q{x:.2} 0 {x:.2} {r:.2}V{:.2}Q{x:.2} {h:.2} {:.2} {h:.2}", x + d, h - r, x + d);
            let brace = |x: f64, d: f64| {
                let (m, y) = (x + d / 2., h * 0.5);
                format!("M{:.2} 0Q{m:.2} 0 {m:.2} {r:.2}V{:.2}Q{m:.2} {y:.2} {x:.2} {y:.2}Q{m:.2} {y:.2} {m:.2} {:.2}V{:.2}Q{m:.2} {h:.2} {:.2} {h:.2}", x + d, y - r, y + r, h - r, x + d)
            };
            match name {
                "leftBracket" => bracket(0., w),
                "rightBracket" => bracket(w, -w),
                "bracketPair" => bracket(0., r) + &bracket(w, -r),
                "leftBrace" => brace(0., w),
                "rightBrace" => brace(w, -w),
                _ => brace(0., 2. * r) + &brace(w, -2. * r),
            }
        }
        "can" | "flowChartMagneticDisk" => {
            let r = (adj(1, 25000.) * s / 2.).min(h / 2.);
            inset = [0., 2. * r, 0., 0.];
            format!("M0 {r:.2}A{0:.2} {r:.2} 0 0 1 {w:.2} {r:.2}V{1:.2}A{0:.2} {r:.2} 0 0 1 0 {1:.2}Z", w / 2., h - r)
        }
        "cube" => {
            let d = adj(1, 25000.) * s;
            inset = [0., d, d, 0.];
            format!("M0 {d:.2}L{d:.2} 0H{w:.2}V{:.2}L{:.2} {h:.2}H0Z", h - d, w - d)
        }
        "foldedCorner" => {
            let d = adj(1, 16667.) * s;
            format!("M0 0H{w:.2}V{:.2}L{:.2} {h:.2}H0Z", h - d, w - d)
        }
        "flowChartDocument" => format!("M0 0H{w:.2}V{0:.2}C{1:.2} {0:.2} {1:.2} {h:.2} 0 {2:.2}Z", h * 0.84, w / 2., h * 0.95),
        "flowChartDelay" => format!("M0 0H{0:.2}A{0:.2} {1:.2} 0 0 1 {0:.2} {h:.2}H0Z", w / 2., h / 2.),
        "teardrop" => format!("M{w:.2} 0V{1:.2}A{0:.2} {1:.2} 0 1 1 {0:.2} 0Z", w / 2., h / 2.),
        "heart" => format!("M{0:.2} {1:.2}C{2:.2} {3:.2} {4:.2} {1:.2} {0:.2} {h:.2}C{5:.2} {1:.2} {6:.2} {3:.2} {0:.2} {1:.2}Z", w / 2., h / 4., w * 0.73, -h * 0.25, w * 1.27, -w * 0.27, w * 0.27),
        "lightningBolt" => p(&[(0.39, 0.), (0.59, 0.28), (0.51, 0.32), (0.77, 0.56), (0.68, 0.6), (1., 1.), (0.46, 0.69), (0.55, 0.64), (0.23, 0.46), (0.35, 0.39), (0., 0.18)]),
        "cloud" | "cloudCallout" => {
            inset = [w * 0.14, h * 0.2, w * 0.18, h * 0.2];
            let at = |x: f64, y: f64| format!("{:.2} {:.2}", x * w, y * h);
            let r = |k: f64| format!("{:.2} {:.2}", k * w, k * h * 1.3);
            let turns = [(0.22, 0.1, 0.17), (0.5, 0.06, 0.16), (0.78, 0.09, 0.16), (0.95, 0.35, 0.16), (0.95, 0.66, 0.17), (0.75, 0.87, 0.16), (0.48, 0.93, 0.15), (0.2, 0.88, 0.15), (0.05, 0.62, 0.15), (0.07, 0.33, 0.16)];
            let mut path = format!("M{}", at(0.07, 0.33));
            for (x, y, k) in turns {
                path += &format!("A{} 0 0 1 {}", r(k), at(x, y));
            }
            path + "Z"
        }
        "moon" => format!("M{w:.2} 0A{w:.2} {0:.2} 0 0 0 {w:.2} {h:.2}A{1:.2} {0:.2} 0 0 1 {w:.2} 0Z", h / 2., w * 0.75),
        "sun" => star(8, 0.7, w, h) ,
        "wave" | "doubleWave" => format!("M0 {0:.2}C{1:.2} {2:.2} {3:.2} {4:.2} {w:.2} {0:.2}V{5:.2}C{3:.2} {6:.2} {1:.2} {7:.2} 0 {5:.2}Z", h * 0.12, w / 3., -h * 0.12, w * 2. / 3., h * 0.36, h * 0.88, h * 1.12, h * 0.64),
        "plaque" => {
            let r = adj(1, 16667.) * s;
            format!("M0 {r:.2}A{r:.2} {r:.2} 0 0 0 {r:.2} 0H{0:.2}A{r:.2} {r:.2} 0 0 0 {w:.2} {r:.2}V{1:.2}A{r:.2} {r:.2} 0 0 0 {0:.2} {h:.2}H{r:.2}A{r:.2} {r:.2} 0 0 0 0 {1:.2}Z", w - r, h - r)
        }
        "halfFrame" => {
            let t = adj(1, 33333.) * s;
            format!("M0 0H{w:.2}L{:.2} {t:.2}H{t:.2}V{:.2}L0 {h:.2}Z", w - t * w / h.max(1.), h - t * h / w.max(1.))
        }
        "corner" => {
            let (a, b) = (adj(1, 50000.) * s, adj(2, 50000.) * s);
            format!("M0 0H{b:.2}V{:.2}H{w:.2}V{h:.2}H0Z", h - a)
        }
        "diagStripe" => p(&[(0.5, 0.), (1., 0.), (0., 1.), (0., 0.5)]),
        _ => {
            known = false;
            p(&[(0., 0.), (1., 0.), (1., 1.), (0., 1.)])
        }
    };
    Outline { path, inset, open, known }
}

/// A shape somebody drew: its paths, with the formulas its points refer to.
fn drawn(geometry: &El, w: f64, h: f64) -> Option<String> {
    let (ew, eh) = (w * 9525., h * 9525.);
    let mut out = String::new();
    for path in geometry.child("pathLst")?.children("path") {
        let (pw, ph) = (path.num("w").filter(|v| *v > 0.).unwrap_or(ew), path.num("h").filter(|v| *v > 0.).unwrap_or(eh));
        let mut names = HashMap::new();
        for (k, v) in [("w", ew), ("h", eh), ("r", ew), ("b", eh), ("l", 0.), ("t", 0.), ("hc", ew / 2.), ("vc", eh / 2.), ("wd2", ew / 2.), ("hd2", eh / 2.), ("ss", ew.min(eh)), ("ls", ew.max(eh)), ("cd2", 10_800_000.), ("cd4", 5_400_000.), ("cd8", 2_700_000.), ("3cd4", 16_200_000.)] {
            names.insert(k.to_string(), v);
        }
        for list in ["avLst", "gdLst"] {
            for g in geometry.child(list).into_iter().flat_map(|l| l.children("gd")) {
                if let (Some(n), Some(f)) = (g.get("name"), g.get("fmla")) {
                    let v = formula(f, &names);
                    names.insert(n.to_string(), v);
                }
            }
        }
        let val = |t: Option<&str>| t.map_or(0., |t| t.parse().ok().or_else(|| names.get(t).copied()).unwrap_or(0.));
        let (sx, sy) = (w / pw, h / ph);
        let mut at = (0., 0.);
        for step in &path.kids {
            let pts: Vec<(f64, f64)> = step.children("pt").map(|p| (val(p.get("x")) * sx, val(p.get("y")) * sy)).collect();
            let list = pts.iter().map(|(x, y)| format!("{x:.2} {y:.2}")).collect::<Vec<_>>().join(" ");
            match step.name.as_str() {
                "moveTo" => out += &format!("M{list}"),
                "lnTo" => out += &format!("L{list}"),
                "cubicBezTo" if pts.len() == 3 => out += &format!("C{list}"),
                "quadBezTo" if pts.len() == 2 => out += &format!("Q{list}"),
                "arcTo" => {
                    let (rx, ry) = (val(step.get("wR")) * sx, val(step.get("hR")) * sy);
                    let (st, sw) = (val(step.get("stAng")) / 60_000., val(step.get("swAng")) / 60_000.);
                    let q = |deg: f64| {
                        let (x, y) = on(rx * 2., ry * 2., deg);
                        (x - rx, y - ry)
                    };
                    // A whole turn is two halves.
                    for part in [st + sw / 2., st + sw] {
                        let (a, b) = (q(part - sw / 2.), q(part));
                        at = (at.0 + b.0 - a.0, at.1 + b.1 - a.1);
                        out += &format!("A{rx:.2} {ry:.2} 0 0 {} {:.2} {:.2}", (sw > 0.) as u8, at.0, at.1);
                    }
                    continue;
                }
                "close" => out += "Z",
                _ => {}
            }
            if let Some(last) = pts.last() {
                at = *last;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn formula(text: &str, names: &HashMap<String, f64>) -> f64 {
    let mut words = text.split_whitespace();
    let how = words.next().unwrap_or("");
    let v: Vec<f64> = words.map(|t| t.parse().ok().or_else(|| names.get(t).copied()).unwrap_or(0.)).collect();
    let g = |i: usize| v.get(i).copied().unwrap_or(0.);
    let turn = |a: f64| a / 60_000. * PI / 180.;
    let out = match how {
        "val" => g(0),
        "*/" => g(0) * g(1) / g(2),
        "+-" => g(0) + g(1) - g(2),
        "+/" => (g(0) + g(1)) / g(2),
        "?:" => if g(0) > 0. { g(1) } else { g(2) },
        "abs" => g(0).abs(),
        "max" => g(0).max(g(1)),
        "min" => g(0).min(g(1)),
        "pin" => g(1).max(g(0)).min(g(2)),
        "sqrt" => g(0).max(0.).sqrt(),
        "mod" => (g(0).powi(2) + g(1).powi(2) + g(2).powi(2)).sqrt(),
        "sin" => g(0) * turn(g(1)).sin(),
        "cos" => g(0) * turn(g(1)).cos(),
        "tan" => g(0) * turn(g(1)).tan(),
        "at2" => g(1).atan2(g(0)) * 180. / PI * 60_000.,
        "cat2" => g(0) * g(2).atan2(g(1)).cos(),
        "sat2" => g(0) * g(2).atan2(g(1)).sin(),
        _ => 0.,
    };
    if out.is_finite() { out } else { 0. }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(xml: &str) -> Outline {
        outline(Some(&El::parse(xml)), 200., 100.)
    }

    #[test]
    fn shapes_have_their_outline_and_text_its_place() {
        assert_eq!(of("<spPr/>").path, "M0.00 0.00L200.00 0.00L200.00 100.00L0.00 100.00Z");
        let t = of(r#"<spPr><prstGeom prst="triangle"/></spPr>"#);
        assert!(t.known && t.path.starts_with("M100.00 0.00L200.00 100.00") && t.inset[1] == 50.);
        let a = of(r#"<spPr><prstGeom prst="rightArrow"><avLst><gd name="adj1" fmla="val 100000"/></avLst></prstGeom></spPr>"#);
        assert!(a.path.starts_with("M0.00 0.00L150.00 0.00"), "{}", a.path);
        assert!(of(r#"<spPr><prstGeom prst="line"/></spPr>"#).open);
        assert!(!of(r#"<spPr><prstGeom prst="gear9"/></spPr>"#).known);
    }

    #[test]
    fn a_drawn_shape_follows_its_formulas() {
        let s = of(r#"<spPr><custGeom><gdLst><gd name="half" fmla="*/ w 1 2"/></gdLst><pathLst><path><moveTo><pt x="0" y="0"/></moveTo><lnTo><pt x="half" y="b"/></lnTo><close/></path></pathLst></custGeom></spPr>"#);
        assert_eq!(s.path, "M0.00 0.00L100.00 100.00Z");
        let own = of(r#"<spPr><custGeom><pathLst><path w="10" h="10"><moveTo><pt x="10" y="5"/></moveTo><arcTo wR="5" hR="5" stAng="0" swAng="10800000"/></path></pathLst></custGeom></spPr>"#);
        assert!(own.path.ends_with("0.00 50.00"), "{}", own.path);
    }
}
