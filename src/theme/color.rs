//! Colour arithmetic: hex, the xterm-256 table, WCAG contrast, blending.
//! The only place a 24-bit colour becomes a 256-colour one.

pub type Rgb = (u8, u8, u8);

/// `rrggbb` with or without `#`.
pub fn parse_hex(hex: &str) -> Option<Rgb> {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some((part(0)?, part(2)?, part(4)?))
}

pub fn to_hex((r, g, b): Rgb) -> String {
    format!("{r:02x}{g:02x}{b:02x}")
}

/// The levels of the 6×6×6 cube. They are not evenly spaced.
const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// Nearest xterm-256 color (the 6×6×6 cube or the grey ramp).
pub fn rgb_to_256(rgb: Rgb) -> u8 {
    let (r, g, b) = rgb;
    let near = |v: u8| (0..6).min_by_key(|&i| (LEVELS[i] as i32 - v as i32).abs()).unwrap_or(0);
    let cube = 16 + 36 * near(r) as u8 + 6 * near(g) as u8 + near(b) as u8;
    let average = (r as i32 + g as i32 + b as i32) / 3;
    let grey = 232 + ((average - 8).max(0) / 10).min(23) as u8;
    let distance = |n: u8| {
        let c = ansi256_rgb(n);
        (c.0 as i32 - r as i32).pow(2) + (c.1 as i32 - g as i32).pow(2) + (c.2 as i32 - b as i32).pow(2)
    };
    if distance(grey) < distance(cube) { grey } else { cube }
}

/// The color a cube or grey-ramp index shows (16 to 255; the first sixteen
/// are the user's own).
pub fn ansi256_rgb(n: u8) -> Rgb {
    if n >= 232 {
        let v = 8 + 10 * (n - 232);
        return (v, v, v);
    }
    let n = n.saturating_sub(16) as usize;
    (LEVELS[n / 36], LEVELS[n / 6 % 6], LEVELS[n % 6])
}

/// Relative luminance (WCAG 2), 0 for black to 1 for white.
pub fn luminance((r, g, b): Rgb) -> f64 {
    let linear = |v: u8| {
        let v = v as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Whether dark text reads better on it than light text.
pub fn is_light(rgb: Rgb) -> bool {
    contrast(rgb, (0, 0, 0)) > contrast(rgb, (255, 255, 255))
}

/// `t` of the way from `a` to `b`.
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// `fg`, moved toward white or black just far enough to have a contrast of
/// `least` on `bg`, in 24-bit and in 256 colors.
pub fn readable(fg: Rgb, bg: Rgb, least: f64) -> Rgb {
    let end = if is_light(bg) { (0, 0, 0) } else { (255, 255, 255) };
    let rounded = |c: Rgb| ansi256_rgb(rgb_to_256(c));
    (0..=20)
        .map(|step| mix(fg, end, step as f32 / 20.0))
        .find(|&c| contrast(c, bg) >= least && contrast(rounded(c), rounded(bg)) >= least)
        .unwrap_or(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_256_table_is_the_real_one() {
        for n in 16..=255u8 {
            assert_eq!(ansi256_rgb(rgb_to_256(ansi256_rgb(n))), ansi256_rgb(n), "{n}");
        }
        assert_eq!(rgb_to_256((0, 0, 0)), 16);
        assert_eq!(rgb_to_256((255, 255, 255)), 231);
        // A neutral near-black stays neutral (it used to become dark blue).
        assert_eq!(ansi256_rgb(rgb_to_256((0x14, 0x16, 0x1c))), (18, 18, 18));
    }

    #[test]
    fn contrast_is_wcags() {
        assert!((contrast((0, 0, 0), (255, 255, 255)) - 21.0).abs() < 0.01);
        assert!((contrast((0x77, 0x77, 0x77), (255, 255, 255)) - 4.48).abs() < 0.01);
        assert!(is_light((0xfd, 0xf6, 0xe3)) && !is_light((0x28, 0x2c, 0x34)));
    }

    #[test]
    fn readable_moves_a_color_no_further_than_needed() {
        assert_eq!(readable((255, 255, 255), (0, 0, 0), 4.5), (255, 255, 255));
        for bg in ["808080", "336699", "fdf6e3", "002b36", "7f7f00"] {
            let bg = parse_hex(bg).unwrap();
            let fg = readable((0x2d, 0xd4, 0xbf), bg, 4.5);
            let best = contrast((0, 0, 0), bg).max(contrast((255, 255, 255), bg));
            assert!(contrast(fg, bg) >= 4.5f64.min(best) - 0.01, "{bg:?} {fg:?}");
        }
    }
}
