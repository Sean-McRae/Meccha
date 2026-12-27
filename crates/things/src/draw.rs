//! A plain renderer: every pixel knows which part it shows. It draws the
//! sheet to look at, and counts what a camera really sees.
//!
//! The sheet is lit to be judged by: a sun that casts shadows, a sky with
//! bright panels that a polished surface mirrors (a dent bends them), and
//! dark where surfaces come close (a gap, a joint).

use crate::geo::{add, cross, dot, len, mul, normal, sub, unit, wide, Bounds, P};
use crate::load::{Camera, Clock, Scene};
use image::{Rgb, RgbImage};

pub(crate) const NONE: u32 = u32::MAX;
const BACK: [f64; 3] = [232.0, 60.0, 170.0];

pub(crate) struct Frame {
    pub w: usize,
    pub h: usize,
    depth: Vec<f32>,
    /// The part each pixel shows.
    pub part: Vec<u32>,
    /// It shows the back of a face.
    pub back: Vec<bool>,
    color: Vec<[u8; 3]>,
    /// Which way the surface looks there, in 1/32000, and how it takes light:
    /// metal, rough, how much of the pixel it covers.
    look: Vec<[i16; 3]>,
    skin: Vec<[u8; 3]>,
}

/// What of a part falls into the frame, before others cover it.
#[derive(Clone, Copy)]
pub(crate) struct Reach {
    pub pixels: u32,
    pub x: (f64, f64),
    pub y: (f64, f64),
    pub behind: bool,
}

pub(crate) enum Paint<'a> {
    Real,
    /// A color for each place on the surface.
    By(&'a dyn Fn(P) -> [f64; 3]),
}

impl Camera {
    /// Looking from `at` to `to`.
    pub fn look(name: &str, at: P, to: P, up: usize, half: f64, flat: bool) -> Camera {
        let mut sky = [0.0; 3];
        sky[up] = 1.0;
        let back = unit(sub(at, to));
        if len(cross(sky, back)) < 1e-6 {
            // Straight up or down: the front stays at the bottom of the picture.
            sky = if up == 1 { [0.0, 0.0, -1.0] } else { [0.0, 1.0, 0.0] };
            if back[up] < 0.0 {
                sky = mul(sky, -1.0);
            }
        }
        let right = unit(cross(sky, back));
        Camera { name: name.into(), at, right, up: cross(back, right), back, half, flat, aspect: None }
    }

    fn see(&self, p: P) -> P {
        let d = sub(p, self.at);
        [dot(d, self.right), dot(d, self.up), -dot(d, self.back)]
    }
}

/// Draws a scene. `spots`, when given, collects what each part would cover
/// alone; `only` leaves the other parts out.
pub(crate) fn draw(scene: &Scene, camera: &Camera, w: usize, h: usize, paint: &Paint, mut spots: Option<&mut Vec<Reach>>, only: Option<&[bool]>, clock: &Clock) -> Frame {
    let mut f = Frame { w, h, depth: vec![f32::INFINITY; w * h], part: vec![NONE; w * h], back: vec![false; w * h], color: vec![[244, 244, 242]; w * h], look: Vec::new(), skin: Vec::new() };
    let lit = matches!(paint, Paint::Real) && spots.is_none();
    if lit {
        (f.look, f.skin) = (vec![[0; 3]; w * h], vec![[0; 3]; w * h]);
    }
    if let Some(spots) = &mut spots {
        **spots = vec![Reach { pixels: 0, x: (f64::INFINITY, f64::NEG_INFINITY), y: (f64::INFINITY, f64::NEG_INFINITY), behind: false }; scene.parts.len()];
    }
    let mut stamp = vec![NONE; if spots.is_some() { w * h } else { 0 }];
    let scale = h as f64 / 2.0 / camera.half;
    let whole = scene.bounds();
    let near = if camera.flat { f64::NEG_INFINITY } else { (whole.diagonal() * 1e-5).max(1e-9) };
    let light = unit(add(add(mul(camera.back, 0.75), mul(camera.up, 0.55)), mul(camera.right, -0.35)));
    let mut work = 0usize;
    for (id, part) in scene.parts.iter().enumerate() {
        if only.is_some_and(|o| !o[id]) {
            continue;
        }
        let smooth = part.normals.len() == part.points.len();
        let seen: Vec<P> = part.points.iter().map(|p| camera.see(wide(*p))).collect();
        for i in 0..part.tris.len() {
            work += 64;
            if work > 1 << 21 {
                work = 0;
                if clock.over() {
                    return f;
                }
            }
            let ids = part.tris[i];
            let eye = ids.map(|k| seen[k as usize]);
            // Cut at the lens: what is behind it is not mirrored into view.
            let mut poly: Vec<(P, [f64; 3])> = Vec::with_capacity(4);
            for k in 0..3 {
                let (a, b) = (eye[k], eye[(k + 1) % 3]);
                let (mut wa, mut wb) = ([0.0; 3], [0.0; 3]);
                (wa[k], wb[(k + 1) % 3]) = (1.0, 1.0);
                if a[2] >= near {
                    poly.push((a, wa));
                }
                if (a[2] >= near) != (b[2] >= near) {
                    let t = (near - a[2]) / (b[2] - a[2]);
                    poly.push((add(a, mul(sub(b, a), t)), add(wa, mul(sub(wb, wa), t))));
                }
            }
            if let Some(spots) = &mut spots {
                spots[id].behind |= poly.len() < 3;
            }
            if poly.len() < 3 {
                continue;
            }
            let m = &scene.materials[part.material(i).min(scene.materials.len() - 1)];
            // See-through: of every four pixels, as many as it covers.
            let cover = if m.alpha >= 0.9 { 4 } else if lit { ((m.alpha * 4.0).round() as usize).clamp(1, 3) } else { 2 };
            let real = part.tri(i);
            let face = unit(normal(&real));
            let to_eye = if camera.flat { camera.back } else { sub(camera.at, real[0]) };
            let from_back = dot(face, to_eye) < 0.0;
            let texture = m.texture.filter(|_| m.shows_color && part.uvs.len() == part.points.len()).and_then(|t| scene.textures[t].small.as_ref());
            let flat: Vec<(f64, f64, f64)> = poly.iter().map(|(p, _)| {
                let over = if camera.flat { 1.0 } else { 1.0 / p[2] };
                (w as f64 / 2.0 + p[0] * over * scale, h as f64 / 2.0 - p[1] * over * scale, over)
            }).collect();
            if let Some(spots) = &mut spots {
                for (x, y, _) in &flat {
                    let r = &mut spots[id];
                    r.x = (r.x.0.min(*x), r.x.1.max(*x));
                    r.y = (r.y.0.min(*y), r.y.1.max(*y));
                }
            }
            for k in 1..poly.len() - 1 {
                let (a, b, c) = (flat[0], flat[k], flat[k + 1]);
                let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
                if area == 0.0 || !area.is_finite() {
                    continue;
                }
                let clip = |v: f64, top: usize| v.clamp(0.0, top as f64) as usize;
                let (x0, x1) = (clip((a.0.min(b.0).min(c.0) - 0.5).ceil(), w), clip((a.0.max(b.0).max(c.0) + 0.5).floor(), w));
                let (y0, y1) = (clip((a.1.min(b.1).min(c.1) - 0.5).ceil(), h), clip((a.1.max(b.1).max(c.1) + 0.5).floor(), h));
                work += x1.saturating_sub(x0) * y1.saturating_sub(y0);
                for y in y0..y1 {
                    let py = y as f64 + 0.5;
                    for x in x0..x1 {
                        let px = x as f64 + 0.5;
                        let v = ((px - a.0) * (c.1 - a.1) - (py - a.1) * (c.0 - a.0)) / area;
                        let u = ((b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0)) / area;
                        let t = 1.0 - u - v;
                        if u < 0.0 || v < 0.0 || t < 0.0 {
                            continue;
                        }
                        let at = y * w + x;
                        if !stamp.is_empty() && stamp[at] != id as u32 {
                            stamp[at] = id as u32;
                            if let Some(spots) = &mut spots {
                                spots[id].pixels += 1;
                            }
                        }
                        let over = t * a.2 + v * b.2 + u * c.2;
                        let deep = if camera.flat { t * poly[0].0[2] + v * poly[k].0[2] + u * poly[k + 1].0[2] } else { 1.0 / over } as f32;
                        if deep >= f.depth[at] || (cover < 4 && [0, 2, 3, 1][(y % 2) * 2 + x % 2] >= cover) {
                            continue;
                        }
                        // Weights of the three real corners, true to depth.
                        let part_of = |j: usize| (t * a.2 * poly[0].1[j] + v * b.2 * poly[k].1[j] + u * c.2 * poly[k + 1].1[j]) / over;
                        let ws = [part_of(0), part_of(1), part_of(2)];
                        let mut color = match paint {
                            Paint::By(by) => by(add(add(mul(real[0], ws[0]), mul(real[1], ws[1])), mul(real[2], ws[2]))),
                            Paint::Real => {
                                let mut color = m.color.map(|c| c as f64);
                                if part.colors.len() == part.points.len() {
                                    let c = ids.map(|i| part.colors[i as usize].map(|c| c as f64));
                                    let own = add(add(mul(c[0], ws[0]), mul(c[1], ws[1])), mul(c[2], ws[2]));
                                    (0..3).for_each(|k| color[k] *= own[k] / 255.0);
                                }
                                if let Some(pic) = texture {
                                    let uv = |k: usize| (0..3).map(|j| part.uvs[ids[j] as usize][k] as f64 * ws[j]).sum::<f64>() * m.tile[k] as f64;
                                    let spot = |v: f64, n: u32| if v.is_finite() { ((v.rem_euclid(1.0) * n as f64) as u32).min(n - 1) } else { 0 };
                                    let p = pic.get_pixel(spot(uv(0), pic.width()), spot(uv(1), pic.height()));
                                    if m.cutout && p[3] < 110 {
                                        continue;
                                    }
                                    (0..3).for_each(|k| color[k] *= p[k] as f64 / 255.0);
                                }
                                if from_back && !m.double_sided { BACK } else { color }
                            }
                        };
                        let mut look = face;
                        if smooth {
                            let n = ids.map(|i| wide(part.normals[i as usize]));
                            let n = add(add(mul(n[0], ws[0]), mul(n[1], ws[1])), mul(n[2], ws[2]));
                            if len(n) > 0.1 {
                                look = unit(n);
                            }
                        }
                        if dot(look, to_eye) < 0.0 {
                            look = mul(look, -1.0);
                        }
                        if lit {
                            f.look[at] = look.map(|v| (v * 32_000.0) as i16);
                            f.skin[at] = [(m.metal * 255.0) as u8, (m.rough * 255.0) as u8, cover as u8];
                        } else {
                            color = mul(color, 0.42 + 0.62 * dot(look, light).max(0.0));
                        }
                        f.depth[at] = deep;
                        f.part[at] = id as u32;
                        f.back[at] = from_back && !m.double_sided;
                        f.color[at] = color.map(|c| c.clamp(0.0, 255.0) as u8);
                    }
                }
            }
        }
    }
    f
}

/// What a screen shows as an amount of light, and back.
fn light_of(v: u8) -> f32 {
    (v as f32 / 255.0).powf(2.2)
}
fn screen_of(v: f32) -> f32 {
    // Bright light runs out softly, so a highlight keeps its shape.
    let v = if v > 0.7 { 0.7 + 0.3 * (1.0 - (-(v - 0.7) / 0.3).exp()) } else { v.max(0.0) };
    v.powf(1.0 / 2.2) * 255.0
}

/// How far the light gets: the scene seen from the sun.
struct Shade {
    sun: Camera,
    depth: Vec<f32>,
    scale: f64,
    hair: f64,
}

impl Shade {
    const N: usize = 1400;

    fn new(scene: &Scene, only: Option<&[bool]>, b: &Bounds, way: P, up: usize, clock: &Clock) -> Shade {
        let far = b.diagonal().max(1e-9);
        let sun = Camera::look("", add(b.center(), mul(way, far)), b.center(), up, far * 0.51, true);
        let (n, scale) = (Self::N, Self::N as f64 / far / 1.02);
        let mut depth = vec![f32::INFINITY; n * n];
        for (id, part) in scene.parts.iter().enumerate() {
            if only.is_some_and(|o| !o[id]) || clock.over() {
                continue;
            }
            let seen: Vec<P> = part.points.iter().map(|p| {
                let p = sun.see(wide(*p));
                [n as f64 / 2.0 + p[0] * scale, n as f64 / 2.0 - p[1] * scale, p[2]]
            }).collect();
            for (i, t) in part.tris.iter().enumerate() {
                if scene.materials[part.material(i).min(scene.materials.len() - 1)].alpha < 0.9 {
                    continue;
                }
                let [a, b, c] = t.map(|k| seen[k as usize]);
                let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                if area == 0.0 || !area.is_finite() {
                    continue;
                }
                let span = |k: usize| {
                    let clip = |v: f64| v.clamp(0.0, n as f64) as usize;
                    (clip((a[k].min(b[k]).min(c[k]) - 0.5).ceil()), clip((a[k].max(b[k]).max(c[k]) + 0.5).floor()))
                };
                let ((x0, x1), (y0, y1)) = (span(0), span(1));
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (px, py) = (x as f64 + 0.5 - a[0], y as f64 + 0.5 - a[1]);
                        let v = (px * (c[1] - a[1]) - py * (c[0] - a[0])) / area;
                        let u = ((b[0] - a[0]) * py - (b[1] - a[1]) * px) / area;
                        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
                            let deep = (a[2] + v * (b[2] - a[2]) + u * (c[2] - a[2])) as f32;
                            let d = &mut depth[y * n + x];
                            *d = d.min(deep);
                        }
                    }
                }
            }
        }
        Shade { sun, depth, scale, hair: far / n as f64 }
    }

    /// How much of the sun reaches this point: 0 to 1.
    fn reaches(&self, p: P, look: P) -> f32 {
        let p = self.sun.see(add(p, mul(look, self.hair * 2.0)));
        let (x, y) = (Self::N as f64 / 2.0 + p[0] * self.scale, Self::N as f64 / 2.0 - p[1] * self.scale);
        let near = (p[2] - self.hair * 1.5) as f32;
        let mut open = 0;
        for (dx, dy) in [(0.0, 0.0), (1.3, 0.4), (-0.4, 1.3), (-1.3, -0.4), (0.4, -1.3), (2.3, -1.6), (1.6, 2.3), (-2.3, 1.6), (-1.6, -2.3)] {
            let (x, y) = ((x + dx) as isize, (y + dy) as isize);
            let inside = (0..Self::N as isize).contains(&x) && (0..Self::N as isize).contains(&y);
            open += (!inside || self.depth[y as usize * Self::N + x as usize] >= near) as u32;
        }
        open as f32 / 9.0
    }
}

/// The room around the thing, as a mirror in it shows it: a floor, a bright
/// band to the sides and a long lamp overhead, with softer edges the
/// rougher the mirror.
fn room(high: f32, rough: f32) -> f32 {
    let edge = |at: f32| {
        let t = ((high - at) / (0.04 + rough * 0.7) + 0.5).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    0.10 + 0.32 * edge(-0.02) + 0.55 * (edge(0.22) - edge(0.48)) + 1.1 * edge(0.80)
}

const WALL: [f32; 3] = [0.36, 0.375, 0.40];

impl Frame {
    /// Lights what was drawn and halves it, each pixel the mean of four.
    fn lit(&self, scene: &Scene, only: Option<&[bool]>, camera: &Camera, around: &Bounds, up: usize, clock: &Clock) -> RgbImage {
        let sky = { let mut s = [0.0; 3]; s[up] = 1.0; s };
        // Over the left shoulder and well above, wherever one looks from.
        let level = unit(cross(camera.right, sky));
        let level = if dot(level, camera.back) < 0.0 { mul(level, -1.0) } else { level };
        let sun = unit(add(add(mul(level, 0.55), mul(camera.right, -0.5)), mul(sky, 1.0)));
        let shade = Shade::new(scene, only, around, sun, up, clock);
        let scale = self.h as f64 / 2.0 / camera.half;
        let (floor, size) = (around.min[up], around.diagonal().max(1e-9));
        let ray = |x: f64, y: f64| ((x - self.w as f64 / 2.0) / scale, (self.h as f64 / 2.0 - y) / scale);
        let place = |x: usize, y: usize, deep: f64| {
            let (rx, ry) = ray(x as f64 + 0.5, y as f64 + 0.5);
            let far = if camera.flat { 1.0 } else { deep };
            sub(add(add(camera.at, mul(camera.right, rx * far)), mul(camera.up, ry * far)), mul(camera.back, deep))
        };
        // Seen a little from above, the thing stands on a floor.
        let stands = !camera.flat && camera.back[up] > 0.05 && camera.at[up] > floor;
        let look_at = |at: usize| self.look[at].map(|v| v as f64 / 32_000.0);
        // Dark where other surfaces stand close in front of this one.
        let open = |x: usize, y: usize| -> f32 {
            let at = y * self.w + x;
            let (p, n) = (place(x, y, self.depth[at] as f64), look_at(at));
            let one = if camera.flat { scale } else { scale / self.depth[at] as f64 };
            let mut dark = [0.0f64; 2];
            for (k, reach) in [size * 0.006, size * 0.04].into_iter().enumerate() {
                let r = (reach * one).clamp(2.0, self.h as f64 * 0.12);
                for i in 0..10 {
                    // A turn that differs from pixel to pixel hides the pattern.
                    let a = (i as f64 + ((x * 7 + y * 13) % 16) as f64 / 16.0) * 0.628;
                    let far = r * if i % 2 == 0 { 1.0 } else { 0.55 };
                    let (qx, qy) = (x as f64 + a.cos() * far, y as f64 + a.sin() * far);
                    if qx < 0.0 || qy < 0.0 || qx >= self.w as f64 || qy >= self.h as f64 {
                        continue;
                    }
                    let (qx, qy) = (qx as usize, qy as usize);
                    let q = qy * self.w + qx;
                    if self.part[q] == NONE || self.skin[q][2] < 4 {
                        continue;
                    }
                    let d = sub(place(qx, qy, self.depth[q] as f64), p);
                    let l = len(d);
                    if l > 0.0 {
                        dark[k] += (dot(d, n) / l - 0.12).max(0.0) * (1.0 - l / reach / 1.6).max(0.0);
                    }
                }
            }
            (1.0 - (dark[0] * 0.13 + dark[1] * 0.12).min(0.8)) as f32
        };
        let shine = |x: usize, y: usize, open: f32| -> [f32; 3] {
            let at = y * self.w + x;
            if self.part[at] == NONE {
                let (rx, ry) = ray(x as f64 + 0.5, y as f64 + 0.5);
                let way = sub(add(mul(camera.right, rx), mul(camera.up, ry)), camera.back);
                if stands && way[up] < -1e-6 {
                    let p = add(camera.at, mul(way, (floor - camera.at[up]) / way[up]));
                    let lit = shade.reaches(p, sky);
                    let near = (1.0 - len(sub(p, around.center())) / size * 0.6).max(0.0) as f32;
                    return WALL.map(|c| c * (0.86 + 0.30 * near) * (0.45 + 0.55 * lit));
                }
                return WALL;
            }
            let (n, p) = (look_at(at), place(x, y, self.depth[at] as f64));
            let to_eye = if camera.flat { camera.back } else { unit(sub(camera.at, p)) };
            let [metal, rough, cover] = self.skin[at];
            let (metal, rough) = (metal as f32 / 255.0, (rough as f32 / 255.0).max(0.03));
            let base = self.color[at].map(light_of);
            let facing = dot(n, sun).max(0.0) as f32;
            let sunny = if facing > 0.0 { facing * shade.reaches(p, n) } else { 0.0 };
            let around_it = (0.34 + 0.16 * n[up] as f32 + 0.08 * dot(n, camera.back) as f32) * open;
            let toward = dot(n, to_eye).clamp(0.0, 1.0);
            let back = sub(mul(n, 2.0 * toward), to_eye);
            let edge = (1.0 - toward as f32).powi(5) * (1.0 - rough);
            let glint = (dot(back, sun).max(0.0) as f32).powf(2.0 / (rough * rough * rough + 0.002)) * (1.0 - rough) * if sunny > 0.0 { 1.4 } else { 0.0 };
            let mirror = room(back[up] as f32, rough) * (0.35 + 0.65 * open) + glint;
            // The few pixels of clear glass carry the whole of its reflection.
            let whole = 4.0 / cover as f32;
            [0, 1, 2].map(|k| {
                let first = 0.04 + (base[k] - 0.04) * metal;
                let mirrored = first + (1.0 - first) * edge;
                base[k] * (1.0 - metal) * (around_it + 0.78 * sunny) + mirrored * mirror * whole.min(3.0)
            })
        };
        let mut out = RgbImage::new(self.w as u32 / 2, self.h as u32 / 2);
        for (y, row) in out.enumerate_rows_mut() {
            for (x, _, pixel) in row {
                let (x, y) = (x as usize * 2, y as usize * 2);
                let solid = (0..4).map(|i| (x + i % 2, y + i / 2)).find(|(x, y)| self.part[y * self.w + x] != NONE && self.skin[y * self.w + x][2] == 4);
                let open = solid.map_or(1.0, |(x, y)| open(x, y));
                // Four that are one smooth spot are lit as one.
                let first = y * self.w + x;
                let alike = [first + 1, first + self.w, first + self.w + 1].iter().all(|at| {
                    self.part[*at] == self.part[first] && (self.part[first] == NONE || (self.skin[*at] == self.skin[first] && self.skin[first][2] == 4 && self.color[*at] == self.color[first] && (0..3).all(|k| self.look[*at][k].abs_diff(self.look[first][k]) < 900)))
                });
                if alike {
                    *pixel = Rgb(shine(x, y, open).map(|v| screen_of(v) as u8));
                    continue;
                }
                let four = [0, 1, 2, 3].map(|i| shine(x + i % 2, y + i / 2, open).map(screen_of));
                *pixel = Rgb([0, 1, 2].map(|k| (four.iter().map(|c| c[k]).sum::<f32>() / 4.0) as u8));
            }
        }
        out
    }
}

const CELL: usize = 440;

pub(crate) struct Shot<'a> {
    pub scene: &'a Scene,
    pub camera: Camera,
    pub label: String,
    /// A color for each place on the surface.
    pub paint: &'a dyn Fn(P) -> [f64; 3],
}

/// Front, side and top at one scale, seen from outside `b`.
pub(crate) fn sides(b: &Bounds, up: usize) -> [Camera; 3] {
    let (c, s) = (b.center(), b.size());
    let half = s[0].max(s[1]).max(s[2]).max(1e-9) * 0.54;
    let far = b.diagonal().max(1e-9);
    // The front of a y-up file looks along +z, of a z-up file along -y.
    let (front, top) = if up == 1 { ([0.0, 0.0, 1.0], [0.0, 1.0, 0.0]) } else { ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]) };
    [("FRONT", front), ("RIGHT SIDE", [1.0, 0.0, 0.0]), ("TOP", top)].map(|(name, way)| Camera::look(name, add(c, mul(way, far)), c, up, half, true))
}

/// A view from the corner at +x and the front (`turn` 1) or the one across from
/// it (-1), a little from above,
/// just wide enough for the points in `b`.
fn corner(scene: &Scene, b: &Bounds, up: usize, turn: f64) -> Camera {
    let way = unit(if up == 1 { [0.75 * turn, 0.38, 0.95 * turn] } else { [0.75 * turn, -0.95 * turn, 0.38] });
    let far = b.diagonal().max(1e-9) * 1.9;
    let count: usize = scene.parts.iter().map(|p| p.points.len()).sum();
    let mut points: Vec<P> = scene.parts.iter().flat_map(|p| &p.points).step_by(count / 100_000 + 1).map(|p| wide(*p)).filter(|p| (0..3).all(|k| p[k] >= b.min[k] && p[k] <= b.max[k])).collect();
    if points.len() < 3 {
        points = (0..8).map(|i| [0, 1, 2].map(|k| if i >> k & 1 == 1 { b.max[k] } else { b.min[k] })).collect();
    }
    let mut to = b.center();
    loop {
        let mut camera = Camera::look("", add(to, mul(way, far)), to, up, 1.0, false);
        let reach = Bounds::of(points.iter().map(|p| { let s = camera.see(*p); [s[0] / s[2], s[1] / s[2], 0.0] }));
        let (middle, wide) = (reach.center(), reach.size());
        let off = middle[0].abs().max(middle[1].abs());
        if off < 0.004 || !off.is_finite() || len(sub(to, b.center())) > far {
            camera.half = wide[1].max(1e-9) * 0.56;
            camera.aspect = Some((wide[0] / wide[1].max(1e-9)).clamp(0.05, 20.0));
            return camera;
        }
        to = add(to, mul(add(mul(camera.right, middle[0]), mul(camera.up, middle[1])), far));
    }
}

const GAP: usize = 6;
const HEAD: usize = 20;
/// The sheet of one thing: wide enough to see its details, and no larger
/// than models look at.
const WIDE: usize = 1536;

fn finish(out: RgbImage) -> Option<Vec<u8>> {
    let mut png = std::io::Cursor::new(Vec::new());
    out.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// One view, lit, `w` by `h`.
fn view(scene: &Scene, only: Option<&[bool]>, camera: &Camera, around: &Bounds, up: usize, w: usize, h: usize, clock: &Clock) -> RgbImage {
    draw(scene, camera, w * 2, h * 2, &Paint::Real, None, only, clock).lit(scene, only, camera, around, up, clock)
}

/// One look as large as the sheet.
pub(crate) fn single(scene: &Scene, camera: &Camera, around: &Bounds, up: usize, clock: &Clock) -> Option<Vec<u8>> {
    let aspect = camera.aspect.unwrap_or(16.0 / 9.0);
    let (w, h) = if aspect >= 1.0 { (WIDE, (WIDE as f64 / aspect) as usize) } else { ((WIDE as f64 * aspect) as usize, WIDE) };
    finish(view(scene, None, camera, around, up, w.max(8), h.max(8), clock))
}

#[derive(Default)]
pub(crate) struct Overview {
    pub sheet: Option<Vec<u8>>,
    /// The three-quarter view alone, as a person would look at the thing.
    pub first: Option<Vec<u8>>,
    /// Of the views from the sides.
    pub pixels_a_unit: f64,
}

/// The whole thing at a look: from two corners, through its camera, and
/// from all sides and above at one scale, each as large as there is room.
/// `around` is what the views are fitted to.
pub(crate) fn overview(scene: &Scene, only: Option<&[bool]>, around: &Bounds, up: usize, own: Option<&Camera>, clock: &Clock) -> Overview {
    let (c, s) = (around.center(), around.size().map(|v| v.max(around.diagonal() * 1e-3).max(1e-9)));
    let far = around.diagonal().max(1e-9) * 4.0;
    let half = (WIDE - 3 * GAP) / 2;
    let mut cells: Vec<(String, Camera, usize, usize)> = Vec::new();
    for (label, turn) in if up == 1 { [("CORNER +X +Z", 1.0), ("CORNER -X -Z", -1.0)] } else { [("CORNER +X -Y", 1.0), ("CORNER -X +Y", -1.0)] } {
        let mut camera = corner(scene, around, up, turn);
        let aspect = camera.aspect.unwrap_or(1.0);
        let h = ((half as f64 / aspect) as usize).clamp(400, 620);
        // Too wide for the cell: step back until its width fits.
        camera.half *= (aspect * h as f64 / half as f64).max(1.0);
        cells.push((label.into(), camera, half, h));
    }
    let own = own.map(|o| (o.clone(), o.aspect.unwrap_or(16.0 / 9.0)));
    // The front of a y-up file looks along +z, of a z-up file along -y.
    let (ahead, long) = if up == 1 { ([0.0, 0.0, 1.0], 2) } else { ([0.0, -1.0, 0.0], 1) };
    // Named by where one stands: which side of a thing is its front, its
    // maker knows and the file does not.
    let names = if up == 1 { ["FROM +Z", "FROM +X", "FROM -Z", "FROM -X"] } else { ["FROM -Y", "FROM +X", "FROM +Y", "FROM -X"] };
    let side = [1.0, 0.0, 0.0];
    let mut above = Camera::look("", add(c, mul({ let mut a = [0.0; 3]; a[up] = 1.0; a }, far)), c, up, 1.0, true);
    // The longer way lies across, with the front where the side view has it.
    let top = if s[long] > s[0] {
        above.right = mul(ahead, -1.0);
        above.up = cross(above.back, above.right);
        (s[long], s[0])
    } else {
        (s[0], s[long])
    };
    let from = |way: P| Camera::look("", add(c, mul(way, far)), c, up, 1.0, true);
    let flat = [
        (names[0], from(ahead), (s[0], s[up])),
        (names[1], from(side), (s[long], s[up])),
        (names[2], from(mul(ahead, -1.0)), (s[0], s[up])),
        (names[3], from(mul(side, -1.0)), (s[long], s[up])),
        ("FROM ABOVE", above, top),
    ];
    // Rows as they fill up, at the largest scale that leaves room for all.
    let room = WIDE - cells[0].3 - HEAD - 2 * GAP;
    let across = (WIDE - 2 * GAP) as f64;
    let rows = |scale: f64| {
        let mut all: Vec<Vec<(usize, usize, usize)>> = vec![Vec::new()];
        let first = own.as_ref().map(|(_, a)| {
            let h = (half as f64 / a).clamp(60.0, 430.0);
            (usize::MAX, ((h * a) as usize).clamp(60, half), h as usize)
        });
        let sized = flat.iter().enumerate().map(|(i, (_, _, (w, h)))| (i, ((w * scale * 1.06) as usize + 8).max(170), ((h * scale * 1.06) as usize + 8).max(40)));
        for cell in first.into_iter().chain(sized) {
            let row = all.last_mut().unwrap();
            if !row.is_empty() && row.iter().map(|c| c.1 + GAP).sum::<usize>() + cell.1 > WIDE - 2 * GAP {
                all.push(vec![cell]);
            } else {
                row.push(cell);
            }
        }
        all
    };
    let high = |rows: &Vec<Vec<(usize, usize, usize)>>| rows.iter().map(|r| r.iter().map(|c| c.2).max().unwrap_or(0) + HEAD + GAP).sum::<usize>();
    let mut scale = flat.iter().map(|f| (across - 8.0) / f.2.0 / 1.06).fold(f64::INFINITY, f64::min);
    while high(&rows(scale)) > room && scale * around.diagonal() > 60.0 {
        scale *= 0.97;
    }
    // Where each cell stands; what a row leaves free widens its cells.
    let mut places = vec![(GAP, GAP), (GAP * 2 + half, GAP)];
    let mut y = GAP * 2 + HEAD + cells[0].3.max(cells[1].3);
    for row in rows(scale) {
        let tall = row.iter().map(|c| c.2).max().unwrap_or(0);
        let more = (WIDE - 2 * GAP + GAP).saturating_sub(row.iter().map(|c| c.1 + GAP).sum()) / row.len();
        let mut x = GAP;
        for (i, w, h) in row {
            places.push((x, y));
            let wide = if i == usize::MAX { w } else { w + more };
            x += wide + GAP;
            cells.push(match own.as_ref().filter(|_| i == usize::MAX) {
                Some((camera, _)) => (format!("CAMERA {}", camera.name), camera.clone(), w, h),
                None => {
                    let mut camera = flat[i].1.clone();
                    camera.half = tall as f64 / 2.0 / scale;
                    (flat[i].0.into(), camera, wide, tall)
                }
            });
        }
        y += tall + HEAD + GAP;
    }
    let mut drawn: Vec<Option<RgbImage>> = crate::together(cells.len(), |i| {
        // The largest first, so that none is left for the end.
        let mut order: Vec<usize> = (0..cells.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(cells[*i].2 * cells[*i].3));
        let (_, camera, w, h) = &cells[order[i]];
        (order[i], view(scene, only, camera, around, up, *w, *h, clock))
    }).into_iter().fold(vec![None; cells.len()], |mut all, (i, picture)| {
        all[i] = Some(picture);
        all
    });
    let mut out = RgbImage::from_pixel(WIDE as u32, y as u32, Rgb([58, 60, 64]));
    for (((label, _, w, _), (x, y)), picture) in cells.iter().zip(&places).zip(&drawn) {
        if let Some(picture) = picture {
            image::imageops::replace(&mut out, picture, *x as i64, (y + HEAD) as i64);
        }
        write(&mut out, label, *x as u32 + 2, *y as u32 + 3, *w as u32);
    }
    Overview { sheet: finish(out), first: drawn.swap_remove(0).and_then(finish), pixels_a_unit: scale }
}

/// Things side by side in even cells, each view in a color of its own.
pub(crate) fn sheet(shots: &[Shot], columns: usize, clock: &Clock) -> Option<Vec<u8>> {
    let rows = shots.len().div_ceil(columns);
    let mut out = RgbImage::from_pixel((columns * (CELL + GAP) + GAP) as u32, (rows * (CELL + HEAD + GAP) + GAP) as u32, Rgb([92, 94, 98]));
    for (i, shot) in shots.iter().enumerate() {
        let (x, y) = (GAP + i % columns * (CELL + GAP), GAP + i / columns * (CELL + HEAD + GAP));
        let frame = draw(shot.scene, &shot.camera, CELL, CELL, &Paint::By(shot.paint), None, None, clock);
        let picture = RgbImage::from_fn(CELL as u32, CELL as u32, |x, y| Rgb(frame.color[y as usize * CELL + x as usize]));
        image::imageops::replace(&mut out, &picture, x as i64, (y + HEAD) as i64);
        write(&mut out, &shot.label, x as u32 + 2, y as u32 + 3, CELL as u32);
    }
    finish(out)
}

/// Capitals and digits, three by five, three pixels to a dot.
fn write(img: &mut RgbImage, text: &str, x: u32, y: u32, wide: u32) {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.:-%+";
    const ROWS: [u16; 41] = [
        0o25755, 0o65656, 0o34443, 0o65556, 0o74647, 0o74644, 0o34553, 0o55755, 0o72227, 0o11152, 0o55655, 0o44447, 0o57755, 0o65555, 0o25552, 0o65644, 0o25563, 0o65655, 0o34216, 0o72222, 0o55557, 0o55552, 0o55775, 0o55255, 0o55222, 0o71247,
        0o75557, 0o26227, 0o61247, 0o61216, 0o55711, 0o74616, 0o34757, 0o71122, 0o75757, 0o75716, 0o00002, 0o02020, 0o00700, 0o51245, 0o02720,
    ];
    let mut at = x;
    for c in text.to_ascii_uppercase().bytes() {
        if at + 12 > img.width() || at + 12 > x + wide {
            return;
        }
        if let Some(k) = LETTERS.iter().position(|l| *l == c) {
            for (row, col) in (0..5u32).flat_map(|r| (0..3u32).map(move |c| (r, c))) {
                if ROWS[k] >> ((4 - row) * 3 + 2 - col) & 1 == 1 {
                    for (dx, dy) in (0..9).map(|i| (i % 3, i / 3)) {
                        img.put_pixel(at + col * 3 + dx, y + row * 3 + dy, Rgb([245, 245, 245]));
                    }
                }
            }
        }
        at += 12;
    }
}
