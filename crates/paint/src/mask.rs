//! Areas of the large canvas, and the arithmetic done on them.

/// Values over a rectangle of the large canvas; zero outside it.
#[derive(Clone)]
pub struct Mask {
    pub x: i64,
    pub y: i64,
    pub w: usize,
    pub h: usize,
    pub v: Vec<f32>,
}

pub type Point = (f32, f32);

impl Mask {
    fn around(points: &[Point], pad: f32, (cw, ch): (usize, usize)) -> Mask {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in points {
            (x0, y0, x1, y1) = (x0.min(*x), y0.min(*y), x1.max(*x), y1.max(*y));
        }
        let x = ((x0 - pad).floor() as i64).clamp(0, cw as i64);
        let y = ((y0 - pad).floor() as i64).clamp(0, ch as i64);
        let w = (((x1 + pad).ceil() as i64).clamp(0, cw as i64) - x).max(0) as usize;
        let h = (((y1 + pad).ceil() as i64).clamp(0, ch as i64) - y).max(0) as usize;
        Mask { x, y, w, h, v: vec![0.0; w * h] }
    }

    pub fn is_empty(&self) -> bool {
        self.v.iter().all(|v| *v <= 0.0)
    }

    pub fn at(&self, x: i64, y: i64) -> f32 {
        let (x, y) = (x - self.x, y - self.y);
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h { 0.0 } else { self.v[y as usize * self.w + x as usize] }
    }

    /// A filled outline (even-odd).
    pub fn area(points: &[Point], canvas: (usize, usize)) -> Mask {
        let mut m = Mask::around(points, 1.0, canvas);
        let mut cuts: Vec<f32> = Vec::new();
        for row in 0..m.h {
            let y = (m.y + row as i64) as f32 + 0.5;
            cuts.clear();
            for i in 0..points.len() {
                let (a, b) = (points[i], points[(i + 1) % points.len()]);
                if (a.1 <= y) != (b.1 <= y) {
                    cuts.push(a.0 + (y - a.1) / (b.1 - a.1) * (b.0 - a.0));
                }
            }
            cuts.sort_by(f32::total_cmp);
            for pair in cuts.chunks_exact(2) {
                let from = ((pair[0] - 0.5).ceil() as i64 - m.x).clamp(0, m.w as i64) as usize;
                let to = ((pair[1] - 0.5).ceil() as i64 - m.x).clamp(0, m.w as i64) as usize;
                if from < to {
                    m.v[row * m.w + from..row * m.w + to].fill(1.0);
                }
            }
        }
        m
    }

    /// A stroke along points, from one width to another.
    pub fn stroke(points: &[Point], from: f32, to: f32, canvas: (usize, usize)) -> Mask {
        let mut m = Mask::around(points, from.max(to) + 1.0, canvas);
        let total: f32 = points.windows(2).map(|p| dist(p[0], p[1])).sum::<f32>().max(1e-3);
        let mut done = 0.0;
        for p in points.windows(2) {
            let len = dist(p[0], p[1]);
            let (r0, r1) = ((from + (to - from) * done / total) / 2.0, (from + (to - from) * (done + len) / total) / 2.0);
            done += len;
            let r = r0.max(r1);
            let row = |v: f32| ((v.floor() as i64 - m.y).clamp(0, m.h as i64)) as usize;
            let col = |v: f32| ((v.floor() as i64 - m.x).clamp(0, m.w as i64)) as usize;
            for y in row(p[0].1.min(p[1].1) - r - 1.0)..row(p[0].1.max(p[1].1) + r + 2.0) {
                for x in col(p[0].0.min(p[1].0) - r - 1.0)..col(p[0].0.max(p[1].0) + r + 2.0) {
                    let c = ((m.x + x as i64) as f32 + 0.5, (m.y + y as i64) as f32 + 0.5);
                    let (dx, dy) = (p[1].0 - p[0].0, p[1].1 - p[0].1);
                    let t = if len < 1e-4 { 0.0 } else { (((c.0 - p[0].0) * dx + (c.1 - p[0].1) * dy) / (len * len)).clamp(0.0, 1.0) };
                    if dist(c, (p[0].0 + dx * t, p[0].1 + dy * t)) <= r0 + (r1 - r0) * t {
                        m.v[y * m.w + x] = 1.0;
                    }
                }
            }
        }
        m
    }

    /// Room for a blur of this size to spread into.
    pub fn grown(&self, by: usize, (cw, ch): (usize, usize)) -> Mask {
        let x = (self.x - by as i64).max(0);
        let y = (self.y - by as i64).max(0);
        let w = ((self.x + (self.w + by) as i64).min(cw as i64) - x).max(0) as usize;
        let h = ((self.y + (self.h + by) as i64).min(ch as i64) - y).max(0) as usize;
        let mut out = Mask { x, y, w, h, v: vec![0.0; w * h] };
        for row in 0..self.h {
            let to = ((self.y - y) as usize + row) * w + (self.x - x) as usize;
            out.v[to..to + self.w].copy_from_slice(&self.v[row * self.w..(row + 1) * self.w]);
        }
        out
    }

    /// Three box blurs, which is a Gaussian to the eye.
    pub fn blurred(mut self, sigma: f32) -> Mask {
        let r = (sigma * 0.95).round() as usize;
        if r == 0 || self.w == 0 || self.h == 0 {
            return self;
        }
        let mut other = vec![0.0; self.v.len()];
        for _ in 0..3 {
            for row in 0..self.h {
                box_line(&self.v[row * self.w..(row + 1) * self.w], &mut other[row * self.w..(row + 1) * self.w], r);
            }
            let (mut line, mut out) = (vec![0.0; self.h], vec![0.0; self.h]);
            for x in 0..self.w {
                for y in 0..self.h {
                    line[y] = other[y * self.w + x];
                }
                box_line(&line, &mut out, r);
                for y in 0..self.h {
                    self.v[y * self.w + x] = out[y];
                }
            }
        }
        self
    }

    /// How far each point inside is from the outline (exact, in pixels).
    /// The canvas's own border is no outline: a form may run off the page.
    pub fn depth(&self, (cw, ch): (usize, usize)) -> Vec<f32> {
        const FAR: f32 = 1e12;
        let (w, h) = (self.w + 2, self.h + 2);
        let mut f = vec![0.0f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let (gx, gy) = (self.x + x as i64 - 1, self.y + y as i64 - 1);
                let off = gx < 0 || gy < 0 || gx >= cw as i64 || gy >= ch as i64;
                if off || self.at(gx, gy) > 0.0 {
                    f[y * w + x] = FAR;
                }
            }
        }
        let mut col = vec![0.0; h];
        for x in 0..w {
            for y in 0..h {
                col[y] = f[y * w + x];
            }
            for (y, v) in lowest(&col).into_iter().enumerate() {
                f[y * w + x] = v;
            }
        }
        for y in 0..h {
            let row = lowest(&f[y * w..(y + 1) * w]);
            f[y * w..(y + 1) * w].copy_from_slice(&row);
        }
        (0..self.h).flat_map(|y| (0..self.w).map(move |x| (x, y))).map(|(x, y)| f[(y + 1) * w + x + 1].sqrt()).collect()
    }
}

fn dist(a: Point, b: Point) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn box_line(from: &[f32], to: &mut [f32], r: usize) {
    let n = from.len();
    let mut sum: f64 = from[..r.min(n)].iter().map(|v| *v as f64).sum();
    for i in 0..n {
        if i + r < n {
            sum += from[i + r] as f64;
        }
        if i > r {
            sum -= from[i - r - 1] as f64;
        }
        to[i] = (sum / (2 * r + 1) as f64) as f32;
    }
}

/// The lower envelope of parabolas: one line of an exact distance transform.
fn lowest(f: &[f32]) -> Vec<f32> {
    let n = f.len();
    let (mut v, mut z) = (vec![0usize; n], vec![0.0f32; n + 1]);
    let mut k = 0;
    (z[0], z[1]) = (f32::MIN, f32::MAX);
    let sq = |i: usize| (i * i) as f32;
    for q in 1..n {
        loop {
            let s = ((f[q] + sq(q)) - (f[v[k]] + sq(v[k]))) / (2 * q - 2 * v[k]) as f32;
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s > z[k] {
                k += 1;
            }
            v[k] = q;
            z[k] = if k == 0 { f32::MIN } else { s };
            z[k + 1] = f32::MAX;
            break;
        }
    }
    k = 0;
    (0..n)
        .map(|q| {
            while z[k + 1] < q as f32 {
                k += 1;
            }
            (q as f32 - v[k] as f32).powi(2) + f[v[k]]
        })
        .collect()
}

/// A smooth line through the points.
pub fn curve(p: &[Point], closed: bool) -> Vec<Point> {
    let n = p.len();
    if n < 3 {
        return p.to_vec();
    }
    let at = |i: i64| if closed { p[i.rem_euclid(n as i64) as usize] } else { p[i.clamp(0, n as i64 - 1) as usize] };
    let mut out = Vec::new();
    for i in 0..(if closed { n } else { n - 1 }) as i64 {
        let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        for s in 0..12 {
            let t = s as f32 / 12.0;
            let f = |a: f32, b: f32, c: f32, d: f32| 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t);
            out.push((f(a.0, b.0, c.0, d.0), f(a.1, b.1, c.1, d.1)));
        }
    }
    if !closed {
        out.push(p[n - 1]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn areas_strokes_distances_and_blurs_are_what_they_say() {
        let m = Mask::area(&[(2.0, 2.0), (12.0, 2.0), (12.0, 10.0), (2.0, 10.0)], (20, 20));
        assert_eq!(m.v.iter().sum::<f32>(), 80.0);
        let d = m.depth((20, 20));
        let deepest = d.iter().cloned().fold(0.0, f32::max);
        assert!((deepest - 4.0).abs() < 0.01, "{deepest}");
        // A form that runs off the page has no rim there.
        let off = Mask::area(&[(-5.0, 0.0), (5.0, 0.0), (5.0, 20.0), (-5.0, 20.0)], (20, 20));
        assert!(off.depth((20, 20))[off.w * 10] > 4.0);
        let s = Mask::stroke(&[(3.0, 10.0), (17.0, 10.0)], 4.0, 4.0, (20, 20));
        assert!((s.v.iter().sum::<f32>() - (14.0 * 4.0 + 12.6)).abs() < 6.0);
        let b = m.grown(6, (20, 20)).blurred(1.5);
        assert!((b.v.iter().sum::<f32>() - 80.0).abs() < 4.0 && b.at(7, 6) > 0.9 && b.at(1, 6) > 0.0);
        assert!(curve(&[(0.0, 0.0), (5.0, 5.0), (10.0, 0.0)], false).len() == 25);
    }
}
