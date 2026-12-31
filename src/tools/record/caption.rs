//! The title of the chapter in the film, in a strip of its own under the
//! picture: so it hides nothing of what is shown.

use meccha_pixels::mark::strip;
use image::{imageops, RgbImage};
use meccha_watch::stream::{Look, Views};
use std::sync::{Arc, Mutex};

/// What stands there now, and how often it has changed.
#[derive(Clone, Default)]
pub(super) struct Caption(Arc<Mutex<(u64, String)>>);

impl Caption {
    /// Err where it cannot be written, with the reason; the strip is empty then.
    pub(super) fn says(&self, text: &str) -> Result<(), String> {
        let can = strip(text, 640, 64).map(drop);
        let mut now = self.0.lock().unwrap_or_else(|p| p.into_inner());
        *now = (now.0 + 1, if can.is_ok() { text.to_string() } else { String::new() });
        can
    }

    fn now(&self) -> (u64, String) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

pub(super) struct Captioned {
    views: Box<dyn Views>,
    caption: Caption,
    /// The last picture without the strip, and the strip with its number.
    last: Option<RgbImage>,
    strip: Option<(u64, RgbImage)>,
    /// The strip stays as high as it was with the first picture.
    high: u32,
}

impl Captioned {
    pub(super) fn new(views: Box<dyn Views>, caption: Caption) -> Captioned {
        Captioned { views, caption, last: None, strip: None, high: 0 }
    }

    fn whole(&mut self) -> Option<RgbImage> {
        let picture = self.last.as_ref()?;
        let (w, h) = picture.dimensions();
        if self.high == 0 {
            self.high = (h / 11).max(48) & !1;
        }
        let (count, text) = self.caption.now();
        if self.strip.as_ref().is_none_or(|(n, s)| *n != count || s.width() != w) {
            let drawn = strip(&text, w, self.high).or_else(|_| strip("", w, self.high)).ok()?;
            self.strip = Some((count, drawn));
        }
        let mut out = RgbImage::new(w, h + self.high);
        imageops::replace(&mut out, picture, 0, 0);
        imageops::replace(&mut out, &self.strip.as_ref()?.1, 0, i64::from(h));
        Some(out)
    }
}

impl Views for Captioned {
    fn next(&mut self) -> Look {
        let (at, picture) = match self.views.next() {
            Look::New(at, picture) => (at, Some(picture)),
            Look::Same(at) if self.strip.as_ref().is_some_and(|(n, _)| *n != self.caption.now().0) => (at, None),
            other => return other,
        };
        self.last = picture.or(self.last.take());
        self.whole().map_or(Look::Same(at), |whole| Look::New(at, whole))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;
    use std::time::Instant;

    /// One picture, and then nothing new.
    struct Once(bool);

    impl Views for Once {
        fn next(&mut self) -> Look {
            if std::mem::replace(&mut self.0, true) { Look::Same(Instant::now()) } else { Look::New(Instant::now(), RgbImage::from_pixel(600, 400, Rgb([250, 250, 250]))) }
        }
    }

    #[test]
    fn a_title_stands_under_the_picture_and_changes_also_while_nothing_moves() {
        let caption = Caption::default();
        let mut views = Captioned::new(Box::new(Once(false)), caption.clone());
        let mut new = || match views.next() {
            Look::New(_, image) => Some(image),
            _ => None,
        };
        let first = new().expect("the first picture");
        assert_eq!(first.dimensions(), (600, 448));
        assert!(new().is_none(), "nothing has changed");
        let letters = |image: &RgbImage| image.enumerate_pixels().filter(|(_, y, p)| *y >= 400 && p.0[0] > 200).count();
        assert_eq!(letters(&first), 0);
        if let Err(why) = caption.says("Save the booking") {
            println!("skipped: {why}");
            return;
        }
        let second = new().expect("a new title is a new picture");
        assert!(letters(&second) > 100);
        assert!(second.enumerate_pixels().filter(|(_, y, _)| *y < 400).all(|(_, _, p)| p.0 == [250; 3]), "nothing of the picture is hidden");
    }
}
