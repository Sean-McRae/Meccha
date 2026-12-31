//! Where something stands in a picture, and where it is empty: seen from the
//! edges alone, so on light ground as on dark, in a program as on a page.

use crate::mark::Place;
use image::RgbImage;

/// Two points beside each other that differ by more are an edge. A gradient
/// is none, the frame of a field in a dark window still is.
const EDGE: u8 = 16;

/// How many edges there are in any part of a picture.
pub struct Ink {
    w: i32,
    h: i32,
    /// For each point how many there are above it and to its left.
    sums: Vec<u32>,
}

impl Ink {
    pub fn of(picture: &RgbImage) -> Ink {
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let (raw, wide) = (picture.as_raw(), w * 3);
        let mut sums = vec![0u32; (w + 1) * (h + 1)];
        let differ = |a: usize, b: usize| (0..3).any(|c| raw[a + c].abs_diff(raw[b + c]) > EDGE);
        for y in 0..h {
            let mut line = 0;
            for x in 0..w {
                let at = y * wide + x * 3;
                line += u32::from(x > 0 && differ(at, at - 3) || y > 0 && differ(at, at - wide));
                sums[(y + 1) * (w + 1) + x + 1] = sums[y * (w + 1) + x + 1] + line;
            }
        }
        Ink { w: w as i32, h: h as i32, sums }
    }

    fn count(&self, left: i32, top: i32, right: i32, bottom: i32) -> u32 {
        let (left, right) = (left.clamp(0, self.w), right.clamp(0, self.w));
        let (top, bottom) = (top.clamp(0, self.h), bottom.clamp(0, self.h));
        if right <= left || bottom <= top {
            return 0;
        }
        let at = |x: i32, y: i32| self.sums[y as usize * (self.w as usize + 1) + x as usize];
        at(right, bottom) + at(left, top) - at(left, bottom) - at(right, top)
    }

    /// Whether something is at this point.
    pub fn at(&self, x: u32, y: u32) -> bool {
        let (x, y) = (x as i32, y as i32);
        self.count(x, y, x + 1, y + 1) > 0
    }

    /// How much of a place has something on it: 0 is empty.
    pub fn share(&self, at: &Place) -> f32 {
        let (x, y, right, bottom) = whole(at);
        let points = (right - x).max(0) * (bottom - y).max(0);
        if points == 0 { 0.0 } else { self.count(x, y, right, bottom) as f32 / points as f32 }
    }

    /// The same with every point that the place touches, also where it covers
    /// only a part of it: a line that is drawn there colours it.
    pub fn touched(&self, at: &Place) -> f32 {
        let (x, y) = ((at.x + 0.01).floor(), (at.y + 0.01).floor());
        self.share(&Place::new(x, y, (at.x + at.w - 0.01).ceil() - x, (at.y + at.h - 0.01).ceil() - y))
    }

    /// Whether a place is inside something hardly higher than itself, as in a
    /// field: that is empty, and still not free.
    pub fn framed(&self, at: &Place) -> bool {
        let (x, y, right, bottom) = whole(at);
        let (wide, high) = (right - x, bottom - y);
        let reach = high * 3 / 2;
        let row = |y: i32| self.count(x, y, right, y + 1) as i32;
        let line = |mut rows: Box<dyn Iterator<Item = i32>>| rows.find(|y| row(*y) > 0).filter(|y| row(*y) * 10 >= wide * 9);
        let (Some(up), Some(_)) = (line(Box::new((y - reach..=y).rev())), line(Box::new(bottom - 1..bottom + reach))) else { return false };
        // One of its ends is a line, too, and ends where the others are: the
        // edge of a larger part of the window goes on.
        let end = |x: i32| self.count(x, y, x + 1, bottom) as i32 * 10 >= high * 9 && self.count(x - 1, up - 6, x + 2, up - 3) == 0;
        let some = |x: &i32| self.count(*x, y, *x + 1, bottom) > 0;
        (0..x).rev().find(some).is_some_and(end) || (right..self.w).find(some).is_some_and(end)
    }

    /// The part of a control that is seen. A box to tick is often as wide as
    /// its row, and ends where its words end.
    pub fn snug(&self, at: &Place) -> Place {
        let (x, y, right, bottom) = whole(at);
        let some = |x: &i32| self.count(*x, y, *x + 1, bottom) > 0;
        let (Some(first), Some(last)) = ((x..right).find(some), (x..right).rev().find(some)) else { return *at };
        let wide = last + 1 - first;
        if wide < 4 || wide as f32 >= at.w * 0.7 {
            return *at;
        }
        let pad = ((bottom - y) / 10).max(3);
        let (from, to) = ((first - pad).max(x), (last + 1 + pad).min(right));
        Place::new(from as f32, at.y, (to - from) as f32, at.h)
    }

    /// What names a field: the words to its left, or else those right above
    /// it. `None` where there are none, or something else stands there.
    pub fn name_of(&self, at: &Place) -> Option<Place> {
        let (x, y, right, bottom) = whole(at);
        let high = bottom - y;
        // Something large is no field.
        if high < 1 || high > self.h / 6 {
            return None;
        }
        self.beside(x, y, high).or_else(|| self.above(x, y, right, high))
    }

    fn beside(&self, x: i32, y: i32, high: i32) -> Option<Place> {
        let (top, bottom) = (y + high * 15 / 100, (y + high * 85 / 100).max(y + high * 15 / 100 + 1));
        let ink = |x: i32| self.count(x, top, x + 1, bottom);
        // A line from top to bottom is the frame of something else.
        let frame = |x: i32| ink(x) * 10 >= (bottom - top) as u32 * 9;
        // Its own frame may be a little wider than it says.
        let first = x - 5;
        let most = (4 * high).max(self.w / 4);
        let end = (0..=first).rev().take_while(|n| first - n <= most).find(|n| ink(*n) > 0)?;
        if frame(end) || end > 0 && frame(end - 1) {
            return None;
        }
        let (mut from, mut empty) = (end, 0);
        for n in (0..=end).rev() {
            if frame(n) || empty > high {
                break;
            }
            if ink(n) > 0 {
                (from, empty) = (n, 0);
            } else {
                empty += 1;
            }
        }
        if end + 1 - from <= 3 {
            return None;
        }
        // Letters reach a little above and below the middle of the field.
        let line = |y: &i32| self.count(from, *y, end + 1, *y + 1) > 0;
        let rows = (y - high / 4).max(0)..(y + high + high / 4).min(self.h);
        let (up, down) = (rows.clone().find(line)?, rows.rev().find(line)?);
        Some(Place::new(from as f32, up as f32, (end + 1 - from) as f32, (down + 1 - up) as f32))
    }

    fn above(&self, x: i32, y: i32, right: i32, high: i32) -> Option<Place> {
        let (left, right) = ((x - 4).max(0), right.min(self.w));
        let ink = |y: i32| self.count(left, y, right, y + 1);
        let frame = |y: i32| ink(y) as i32 * 10 >= (right - left) * 8;
        let first = y - 5;
        let end = (0..=first).rev().take_while(|n| (first - n) * 10 <= high * 6).find(|n| ink(*n) > 0)?;
        let (mut from, mut empty) = (end, 0);
        for n in (0..=end).rev() {
            if empty > 3 {
                break;
            }
            if frame(n) {
                return None;
            }
            if ink(n) > 0 {
                (from, empty) = (n, 0);
            } else {
                empty += 1;
            }
        }
        let tall = end + 1 - from;
        if tall < 4 || tall * 10 > high * 12 {
            return None;
        }
        let some = |x: &i32| self.count(*x, from, *x + 1, end + 1) > 0;
        let (begins, ends) = ((left..right).find(some)?, (left..right).rev().find(some)?);
        // It begins where the field begins.
        ((begins - left) * 10 <= (right - left) * 3 + 40).then(|| Place::new(begins as f32, from as f32, (ends + 1 - begins) as f32, tall as f32))
    }
}

fn whole(at: &Place) -> (i32, i32, i32, i32) {
    (at.x.round() as i32, at.y.round() as i32, (at.x + at.w).round() as i32, (at.y + at.h).round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// A form as programs and pages draw it, on light ground or dark. Letters
    /// are thin strokes with gaps between them.
    struct Form(RgbImage, [u8; 3], [u8; 3]);

    impl Form {
        fn new(dark: bool) -> Form {
            let (ground, frame, ink) = if dark { ([52; 3], [27; 3], [230; 3]) } else { ([246; 3], [190; 3], [40; 3]) };
            Form(RgbImage::from_pixel(760, 520, Rgb(ground)), frame, ink)
        }

        fn words(&mut self, x: u32, y: u32, letters: u32) {
            for n in 0..letters {
                for dy in 0..10 {
                    self.0.put_pixel(x + n * 7, y + dy, Rgb(self.2));
                    self.0.put_pixel(x + n * 7 + dy / 3, y + 9, Rgb(self.2));
                }
            }
        }

        fn field(&mut self, x: u32, y: u32, w: u32, h: u32) -> Place {
            for n in x..x + w {
                self.0.put_pixel(n, y, Rgb(self.1));
                self.0.put_pixel(n, y + h - 1, Rgb(self.1));
            }
            for n in y..y + h {
                self.0.put_pixel(x, n, Rgb(self.1));
                self.0.put_pixel(x + w - 1, n, Rgb(self.1));
            }
            Place::new(x as f32, y as f32, w as f32, h as f32)
        }
    }

    #[test]
    fn a_field_is_named_by_what_stands_beside_it_or_above_it() {
        for dark in [false, true] {
            let mut form = Form::new(dark);
            // Words to the left, in a column as wide as the longest.
            form.words(14, 24, 16);
            let first = form.field(146, 14, 304, 34);
            form.words(14, 66, 7);
            let second = form.field(146, 56, 304, 34);
            let ink = Ink::of(&form.0);
            for (field, letters, y) in [(first, 16, 24.0), (second, 7, 66.0)] {
                let name = ink.name_of(&field).unwrap_or_else(|| panic!("{dark}: nothing for {field:?}"));
                assert!(name.x <= 14.0 && name.x + name.w >= (14 + (letters - 1) * 7) as f32 && (name.y - y).abs() < 2.0 && name.h < 14.0, "{dark} {name:?}");
            }
            // Words above, and another field to the left.
            let mut form = Form::new(dark);
            form.words(48, 176, 7);
            form.field(48, 197, 220, 38);
            form.words(292, 176, 9);
            let right = form.field(292, 197, 220, 38);
            let name = Ink::of(&form.0).name_of(&right).unwrap();
            assert!((name.x - 292.0).abs() < 2.0 && (name.y - 176.0).abs() < 2.0 && name.w > 50.0, "{dark} {name:?}");
            // A field right under another one has no name there.
            let mut form = Form::new(dark);
            form.field(146, 14, 304, 34);
            let under = form.field(146, 56, 304, 34);
            assert_eq!(Ink::of(&form.0).name_of(&under), None, "{dark}");
        }
    }

    #[test]
    fn a_control_ends_where_its_words_end() {
        for dark in [false, true] {
            let mut form = Form::new(dark);
            form.field(150, 185, 16, 16);
            form.words(170, 187, 11);
            let field = form.field(146, 56, 304, 34);
            let ink = Ink::of(&form.0);
            let row = ink.snug(&Place::new(146.0, 184.0, 304.0, 18.0));
            assert!(row.x >= 146.0 && row.x <= 150.0 && (240.0..256.0).contains(&(row.x + row.w)) && row.h == 18.0, "{dark} {row:?}");
            assert_eq!(ink.snug(&field), field, "a frame is all of it");
            let empty = Place::new(500.0, 400.0, 100.0, 40.0);
            assert_eq!((ink.snug(&empty), ink.share(&empty)), (empty, 0.0));
            assert!(ink.share(&field) > 0.0);
            // In a field nothing stands, and it is not free. Under it is.
            assert!(ink.framed(&Place::new(200.0, 62.0, 100.0, 22.0)) && !ink.framed(&Place::new(200.0, 110.0, 100.0, 22.0)), "{dark}");
            // Between two fields in a frame around all of them.
            let mut form = Form::new(dark);
            form.field(20, 20, 600, 400);
            form.field(60, 60, 304, 34);
            form.field(60, 130, 304, 34);
            let ink = Ink::of(&form.0);
            assert!(!ink.framed(&Place::new(100.0, 101.0, 100.0, 22.0)) && ink.framed(&Place::new(100.0, 66.0, 100.0, 22.0)), "{dark}");
        }
    }
}
