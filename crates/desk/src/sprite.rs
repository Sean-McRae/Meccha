//! Meccha's own pointer: a teal arrow without a tail and the fox beside it.
//! It must never be taken for the person's.

/// Its width and height at a scale of 1, and where in it the tip is.
pub const SIZE: f64 = 40.0;
pub const TIP: f64 = 2.0;

/// Whether it shall be in pictures of the screen too, for whoever films it.
#[cfg(any(windows, target_os = "macos"))]
pub fn filmed() -> bool {
    std::env::var_os("MECCHA_POINTER_IN_PICTURES").is_some()
}

/// How much larger than the screen asks for: tests see so what a finer
/// screen shows.
pub fn larger() -> f64 {
    std::env::var("MECCHA_POINTER_SCALE").ok().and_then(|s| s.parse().ok()).filter(|k| (0.5..=4.0).contains(k)).unwrap_or(1.0)
}

type Shape = (&'static [(f64, f64)], u32);

const ARROW: &[Shape] = &[
    (&[(0.0, 0.0), (20.6, 9.4), (11.6, 12.0), (8.0, 20.8)], 0x0f2a33),
    (&[(1.9, 1.9), (16.8, 8.9), (10.2, 10.8), (7.6, 17.2)], 0x5bd0c5),
    (&[(1.9, 1.9), (10.2, 10.8), (7.6, 17.2)], 0x3a9ea1),
];

/// The brand's small fox, in a square of 32.
const FOX: &[Shape] = &[
    (&[(4.0, 0.0), (13.0, 9.6), (9.0, 15.0), (3.0, 15.0)], 0x5bd0c5),
    (&[(4.0, 0.0), (13.0, 9.6), (10.6, 11.6)], 0x8ff0e2),
    (&[(5.2, 5.0), (9.8, 11.4), (5.0, 13.4)], 0xf2ae62),
    (&[(28.0, 0.0), (19.0, 9.6), (23.0, 15.0), (29.0, 15.0)], 0x3a9ea1),
    (&[(28.0, 0.0), (19.0, 9.6), (21.4, 11.6)], 0x4fc3bb),
    (&[(26.8, 5.0), (22.2, 11.4), (27.0, 13.4)], 0xd98b48),
    (&[(1.0, 19.6), (9.0, 19.0), (16.0, 28.0), (16.0, 31.6), (14.0, 31.0)], 0xb9c4d1),
    (&[(31.0, 19.6), (23.0, 19.0), (16.0, 28.0), (16.0, 31.6), (18.0, 31.0)], 0x93a0b1),
    (&[(5.0, 20.0), (14.4, 18.0), (16.0, 22.0), (16.0, 30.2), (13.4, 28.8)], 0xffffff),
    (&[(27.0, 20.0), (17.6, 18.0), (16.0, 22.0), (16.0, 30.2), (18.6, 28.8)], 0xe9edf2),
    (&[(3.0, 14.4), (9.0, 11.0), (10.0, 21.0), (6.0, 21.8), (1.0, 19.6)], 0x5bd0c5),
    (&[(29.0, 14.4), (23.0, 11.0), (22.0, 21.0), (26.0, 21.8), (31.0, 19.6)], 0x3a9ea1),
    (&[(9.0, 11.2), (13.0, 9.2), (16.0, 9.0), (14.0, 18.0), (9.0, 15.0)], 0x74e2d5),
    (&[(23.0, 11.2), (19.0, 9.2), (16.0, 9.0), (18.0, 18.0), (23.0, 15.0)], 0x45b3b0),
    (&[(16.0, 9.0), (13.8, 15.0), (14.0, 24.0), (16.0, 25.0)], 0x8ff0e2),
    (&[(16.0, 9.0), (18.2, 15.0), (18.0, 24.0), (16.0, 25.0)], 0x5bd0c5),
    (&[(8.0, 14.0), (13.8, 15.8), (14.2, 20.2), (10.4, 20.8), (5.4, 18.0)], 0x1f2a3d),
    (&[(24.0, 14.0), (18.2, 15.8), (17.8, 20.2), (21.6, 20.8), (26.6, 18.0)], 0x1f2a3d),
    (&[(9.8, 16.1), (11.8, 16.1), (12.1, 18.1), (10.1, 18.1)], 0x8ffbec),
    (&[(22.2, 16.1), (20.2, 16.1), (19.9, 18.1), (21.9, 18.1)], 0x8ffbec),
    (&[(13.8, 24.4), (18.2, 24.4), (17.8, 27.4), (16.0, 28.8), (14.2, 27.4)], 0x141c28),
];

fn inside(shape: &[(f64, f64)], x: f64, y: f64) -> bool {
    let mut odd = false;
    let mut last = shape[shape.len() - 1];
    for p in shape {
        if (p.1 > y) != (last.1 > y) && x < (last.0 - p.0) * (y - p.1) / (last.1 - p.1) + p.0 {
            odd = !odd;
        }
        last = *p;
    }
    odd
}

/// It at this scale: how many pixels wide and high it is, and four bytes a
/// pixel, blue first, the colors already dimmed by how much they cover.
pub fn draw(scale: f64) -> (usize, Vec<u8>) {
    const FINE: usize = 4;
    let size = (SIZE * scale).ceil().max(1.0) as usize;
    let mut out = vec![0u8; size * size * 4];
    // Where the fox sits, and how large it is.
    let (fx, fy, fk) = (17.5, 17.5, 20.0 / 32.0);
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 4];
            for i in 0..FINE * FINE {
                let at = |v: usize, i: usize| (v as f64 + (i as f64 + 0.5) / FINE as f64) / scale - TIP;
                let (px, py) = (at(x, i % FINE), at(y, i / FINE));
                let hit = |shapes: &[Shape], x: f64, y: f64| shapes.iter().rev().find(|(s, _)| inside(s, x, y)).map(|(_, c)| *c);
                if let Some(c) = hit(FOX, (px + TIP - fx) / fk, (py + TIP - fy) / fk).or_else(|| hit(ARROW, px, py)) {
                    for (n, shift) in [(0, 0), (1, 8), (2, 16)] {
                        sum[n] += c >> shift & 0xff;
                    }
                    sum[3] += 255;
                }
            }
            let to = (y * size + x) * 4;
            for n in 0..4 {
                out[to + n] = (sum[n] / (FINE * FINE) as u32) as u8;
            }
        }
    }
    (size, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tip_is_where_it_points_and_the_fox_beside_it() {
        for scale in [1.0, 1.5, 2.0] {
            let (size, p) = draw(scale);
            assert_eq!((size, p.len()), ((SIZE * scale) as usize, size * size * 4));
            let there = |x: f64, y: f64| p[((y * scale) as usize * size + (x * scale) as usize) * 4 + 3];
            assert!(there(TIP + 4.0, TIP + 4.0) > 200 && there(27.0, 27.0) > 200, "{scale}");
            assert_eq!((there(0.0, 0.0), there(1.0, 38.0), there(38.0, 1.0)), (0, 0, 0));
            assert!(p.chunks(4).all(|c| c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3]), "dimmed by what they cover");
        }
    }
}
