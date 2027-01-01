//! A screen of characters as a picture: every one in its cell, in letters that
//! are all equally wide, with its colors and the cursor.

use crate::mark::{blend, first_font, fonts_with, has};
use ab_glyph::{point, Font, FontArc, PxScale, ScaleFont};
use image::{Rgb, RgbImage};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// What stands in one cell.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// Nothing, or a letter with what belongs over it.
    pub text: String,
    pub ink: [u8; 3],
    pub ground: [u8; 3],
    pub bold: bool,
    pub underline: bool,
    /// It takes the next cell, too.
    pub wide: bool,
}

/// The largest height of a cell: more is no easier to read.
const MOST: f32 = 48.0;
/// And the least that can still be read at all.
const LEAST: f32 = 8.0;

/// How much of each point a letter covers, and where its first point is from
/// the corner of its cell.
struct Drawn {
    at: (i32, i32),
    w: u32,
    share: Vec<f32>,
}

/// Draws such screens, all in cells of one size.
pub struct Cells {
    /// The one with equally wide letters first, then those that have what it
    /// has not.
    fonts: Vec<FontArc>,
    size: f32,
    cell: (u32, u32),
    drawn: HashMap<(char, bool), Option<Drawn>>,
    /// Letters no font here has.
    missing: HashSet<char>,
}

/// Nothing is to be seen of it.
fn blank(c: char) -> bool {
    c.is_whitespace() || c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{FE00}'..='\u{FE0F}' | '\u{2800}')
}

/// The font whose letters are all equally wide.
fn even() -> Option<FontArc> {
    static EVEN: OnceLock<Option<FontArc>> = OnceLock::new();
    EVEN.get_or_init(|| {
        const FIRST: &[&str] = &["consola.ttf", "cascadiamono.ttf", "menlo.ttc", "sfnsmono.ttf", "dejavusansmono.ttf", "liberationmono-regular.ttf", "notosansmono-regular.ttf", "ubuntumono-r.ttf", "freemono.ttf", "cour.ttf"];
        let rank = |name: &str| FIRST.iter().position(|f| *f == name).or_else(|| (name.contains("mono") && !["bold", "italic", "oblique", "light", "thin", "medium", "black"].iter().any(|k| name.contains(k))).then_some(FIRST.len()));
        let equal = |font: &FontArc| {
            let wide = |c: char| font.h_advance_unscaled(font.glyph_id(c));
            "iMW.".chars().all(|c| has(font, c) && (wide(c) - wide('M')).abs() < 1.0)
        };
        first_font(rank, equal)
    }).clone()
}

impl Cells {
    /// For so many columns and rows, as large as they are whole within this.
    pub fn new((columns, rows): (usize, usize), (w, h): (u32, u32)) -> Result<Cells, String> {
        let font = match even() {
            Some(font) => font,
            // Each letter in the middle of its cell, then.
            None => fonts_with(&mut ('!'..='~').collect()).into_iter().next().ok_or("there is no font on this computer")?,
        };
        let part = font.as_scaled(PxScale::from(1.0)).h_advance(font.glyph_id('M')).max(0.1);
        let (across, down) = (w as f32 / columns.max(1) as f32, h as f32 / rows.max(1) as f32);
        // Whole points, or lines that belong together would not meet.
        let wide = (across.min(down * part).min(MOST * part).max(LEAST * part) as u32).max(3);
        let size = wide as f32 / part;
        let high = (size as u32).max(5);
        Ok(Cells { fonts: vec![font], size, cell: (wide, high), drawn: HashMap::new(), missing: HashSet::new() })
    }

    /// How large one is.
    pub fn cell(&self) -> (u32, u32) {
        self.cell
    }

    /// Looks for a font for each letter that has none yet: for all of them at
    /// once, for it reads many files.
    fn prepare(&mut self, rows: &[Vec<Cell>]) {
        let mut need: Vec<char> = rows.iter().flatten().flat_map(|cell| cell.text.chars()).filter(|c| !blank(*c) && !self.missing.contains(c) && !self.drawn.contains_key(&(*c, false)) && !self.drawn.contains_key(&(*c, true))).collect();
        need.sort_unstable();
        need.dedup();
        need.retain(|c| !self.fonts.iter().any(|font| has(font, *c)));
        if need.is_empty() {
            return;
        }
        self.fonts.extend(fonts_with(&mut need));
        self.missing.extend(need);
    }

    fn draws(&self, c: char, wide: bool) -> Option<Drawn> {
        let font = self.fonts.iter().find(|font| has(*font, c))?;
        let scale = PxScale::from(self.size);
        let scaled = font.as_scaled(scale);
        let room = self.cell.0 as f32 * if wide { 2.0 } else { 1.0 };
        let advance = scaled.h_advance(font.glyph_id(c));
        // One of another font may be too wide for its cell: then it is smaller.
        let scale = if advance > room * 1.05 { PxScale { x: self.size * room / advance, y: self.size } } else { scale };
        let advance = advance.min(room * 1.05);
        let base = self.fonts[0].as_scaled(PxScale::from(self.size)).ascent();
        let outline = font.outline_glyph(font.glyph_id(c).with_scale_and_position(scale, point(((room - advance) / 2.0).max(0.0), base)))?;
        let bounds = outline.px_bounds();
        let (w, h) = (bounds.width().ceil().max(1.0) as u32, bounds.height().ceil().max(1.0) as u32);
        let mut share = vec![0.0; (w * h) as usize];
        outline.draw(|x, y, covered| {
            if let Some(at) = share.get_mut((y * w + x) as usize).filter(|_| x < w) {
                *at = covered.clamp(0.0, 1.0);
            }
        });
        Some(Drawn { at: (bounds.min.x as i32, bounds.min.y as i32), w, share })
    }

    /// `cursor`: its row and column, if it is to be seen.
    pub fn picture(&mut self, rows: &[Vec<Cell>], ground: [u8; 3], cursor: Option<(usize, usize)>) -> RgbImage {
        self.prepare(rows);
        let (wide, high) = self.cell;
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0).max(1) as u32;
        let mut out = RgbImage::from_pixel(columns * wide, rows.len().max(1) as u32 * high, Rgb(ground));
        let fill = |out: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, color: [u8; 3]| {
            for y in y..(y + h).min(out.height()) {
                for x in x..(x + w).min(out.width()) {
                    out.put_pixel(x, y, Rgb(color));
                }
            }
        };
        let of = |cell: &Cell, at: (usize, usize)| if cursor == Some(at) { (cell.ground, cell.ink) } else { (cell.ink, cell.ground) };
        // The grounds first: a letter may reach into the next cell.
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                let (_, under) = of(cell, (r, c));
                if under != ground {
                    fill(&mut out, c as u32 * wide, r as u32 * high, if cell.wide { 2 * wide } else { wide }, high, under);
                }
            }
        }
        let thin = (high / 16).max(1);
        for (r, row) in rows.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                let (ink, _) = of(cell, (r, c));
                let (x, y) = (c as u32 * wide, r as u32 * high);
                let room = if cell.wide { 2 * wide } else { wide };
                if cell.underline {
                    fill(&mut out, x, y + high - 2 * thin, room, thin, ink);
                }
                for letter in cell.text.chars().filter(|c| !blank(*c)) {
                    if !self.drawn.contains_key(&(letter, cell.wide)) {
                        let drawn = self.draws(letter, cell.wide);
                        self.drawn.insert((letter, cell.wide), drawn);
                    }
                    let Some(drawn) = self.drawn.get(&(letter, cell.wide)).and_then(Option::as_ref) else {
                        // That something stands there is not kept back.
                        let (w, h) = (room.saturating_sub(4).max(1), high / 2);
                        for (x, y, w, h) in [(x + 2, y + high / 4, w, thin), (x + 2, y + high / 4 + h, w, thin), (x + 2, y + high / 4, thin, h), (x + 1 + w, y + high / 4, thin, h)] {
                            fill(&mut out, x, y, w, h, ink);
                        }
                        continue;
                    };
                    for shift in 0..if cell.bold { thin as i32 + 1 } else { 1 } {
                        for (n, share) in drawn.share.iter().enumerate().filter(|(_, share)| **share > 0.0) {
                            let (px, py) = (x as i32 + drawn.at.0 + shift + (n as u32 % drawn.w) as i32, y as i32 + drawn.at.1 + (n as u32 / drawn.w) as i32);
                            if px >= 0 && py >= 0 && (px as u32) < out.width() && (py as u32) < out.height() {
                                blend(out.get_pixel_mut(px as u32, py as u32), ink, *share);
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str, ink: [u8; 3], ground: [u8; 3]) -> Cell {
        Cell { text: text.into(), ink, ground, bold: false, underline: false, wide: false }
    }

    #[test]
    fn characters_stand_in_their_cells_in_their_colors_and_as_large_as_there_is_room() {
        const DARK: [u8; 3] = [20, 20, 20];
        let mut cells = Cells::new((40, 10), (1280, 720)).unwrap();
        let (wide, high) = cells.cell();
        assert!(wide * 40 <= 1280 && high * 10 <= 720 && high >= 40, "{wide}x{high}");
        let small = Cells::new((200, 60), (1280, 720)).unwrap().cell();
        assert!(small.0 * 200 <= 1280 && small.1 * 60 <= 720, "{small:?}");
        let mut rows = vec![vec![cell("", [230; 3], DARK); 40]; 10];
        rows[1][3] = cell("M", [250, 60, 60], DARK);
        rows[2][5] = Cell { underline: true, ..cell("i", [60, 250, 60], [0, 0, 90]) };
        rows[4][8] = Cell { bold: true, ..cell("M", [250, 60, 60], DARK) };
        // A letter no font has is not passed over in silence.
        rows[6][6] = cell("\u{E123}", [250, 250, 0], DARK);
        let picture = cells.picture(&rows, DARK, Some((3, 2)));
        assert_eq!(picture.dimensions(), (wide * 40, high * 10));
        let count = |r: u32, c: u32, is: &dyn Fn([u8; 3]) -> bool| (0..wide * high).filter(|n| is(picture.get_pixel(c * wide + n % wide, r * high + n / wide).0)).count();
        let red = |p: [u8; 3]| p[0] > 180 && p[1] < 100;
        assert!(count(1, 3, &red) > 20 && count(4, 8, &red) > count(1, 3, &red), "{} {}", count(1, 3, &red), count(4, 8, &red));
        assert!(count(2, 5, &|p| p == [0, 0, 90]) > 20 && count(2, 5, &|p| p[1] > 180) > wide as usize);
        assert_eq!(count(3, 2, &|p| p == [230; 3]), (wide * high) as usize, "the cursor fills its cell");
        assert!(count(6, 6, &|p| p != DARK) > 4);
        assert_eq!(count(0, 0, &|p| p == DARK), (wide * high) as usize);
    }
}
