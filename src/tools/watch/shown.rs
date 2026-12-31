//! What is on the desktop, watched along: one window, also where others cover
//! it, or a screen. Nothing is raised, moved or focused for it, and what is
//! the person's own (a password manager, a question of the system) is not in
//! the pictures.

use super::along::{Opens, Source};
use crate::tools::computer;
use image::RgbImage;
use meccha_desk::{guard, Backend, Desk, Picture, Rect, Window};
use meccha_watch::stream::{Look, Views};
use std::time::{Duration, Instant};

/// Between two pictures. A film shows more; a look does not need them.
const APART: Duration = Duration::from_millis(80);
/// As wide as a look needs it.
pub(super) const WIDE: u32 = 640;

#[derive(Clone, Debug, PartialEq)]
enum What {
    Window(u64),
    Screen(Rect),
}

/// Whether `asked` names something called `name`.
pub(super) fn means(name: &str, asked: &str) -> bool {
    let (name, asked) = (name.to_lowercase(), asked.trim().to_lowercase());
    !asked.is_empty() && (name.contains(&asked) || guard::same_program(&name, &asked))
}

/// The window or screen a call names, by its name for the person, and how it
/// is opened. Its pictures are at most `wide`; `None`: as large as it is.
pub(super) async fn find(source: &Source, crop: Option<[i32; 4]>, wide: Option<u32>) -> Result<(String, Opens), String> {
    let backend = computer::pick(&serde_json::json!({}))?;
    if backend == Backend::Wayland {
        return Err("This desktop (Wayland) lets no program look at windows all the time. A film can be watched by its file or address.".into());
    }
    let (source, on) = (source.clone(), backend.clone());
    // A desktop stays on the thread it was opened on.
    let (name, what) = tokio::task::spawn_blocking(move || {
        let mut desk = meccha_desk::open(&on)?;
        choose(desk.as_mut(), &source)
    }).await.map_err(|e| e.to_string())??;
    let opens: Opens = Box::new(move || {
        let mut desk = meccha_desk::open(&backend)?;
        let own = desk.own();
        Ok(Box::new(Shown { desk, own, what, crop, wide, next: Instant::now() }) as Box<dyn Views>)
    });
    Ok((name, opens))
}

fn choose(desk: &mut dyn Desk, source: &Source) -> Result<(String, What), String> {
    if let Source::Screen(name) = source {
        let screens = desk.screens()?;
        let found = if name.is_empty() { screens.iter().find(|s| s.main).or(screens.first()) } else { screens.iter().find(|s| s.name.to_lowercase().contains(name)).or_else(|| screens.get(name.parse::<usize>().ok()?.checked_sub(1)?)) };
        let Some(screen) = found else {
            return Err(format!("There is no screen \"{name}\". There are: {}.", screens.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")));
        };
        let which = if screens.len() > 1 { format!("the screen {}", screen.name) } else { "the screen".into() };
        return Ok((which, What::Screen(screen.rect)));
    }
    let Source::Window(asked) = source else { return Err("That is no window.".into()) };
    let own = desk.own();
    let windows: Vec<Window> = desk.windows()?.into_iter().filter(|w| !w.shell && !w.popup && !own.contains(&w.pid)).collect();
    let wanted = asked.trim().to_lowercase();
    let found = windows.iter().find(|w| w.title.to_lowercase() == wanted)
        .or_else(|| windows.iter().find(|w| guard::same_program(&w.program, asked)))
        .or_else(|| windows.iter().find(|w| w.title.to_lowercase().contains(&wanted)));
    let Some(window) = found else {
        let names: Vec<String> = windows.iter().take(20).map(called).collect();
        return Err(format!("No window is called \"{asked}\". Open are: {}. A film can also be watched by its file or address.", if names.is_empty() { "none".into() } else { names.join("; ") }));
    };
    if let Some(why) = guard::persons(window) {
        return Err(format!("{why}."));
    }
    Ok((called(window), What::Window(window.id)))
}

fn called(w: &Window) -> String {
    let title: String = w.title.chars().take(60).collect();
    if title.is_empty() || title == w.program { w.program.clone() } else { format!("{title} ({})", w.program) }
}

struct Shown {
    desk: Box<dyn Desk>,
    /// The processes Meccha itself shows: its window is not in the picture.
    own: Vec<u32>,
    what: What,
    crop: Option<[i32; 4]>,
    wide: Option<u32>,
    next: Instant,
}

impl Shown {
    fn look(&mut self) -> Look {
        let at = Instant::now();
        let windows = match self.desk.windows() {
            Ok(windows) => windows,
            Err(why) => return Look::Unseen(at, why),
        };
        let picture = match self.what {
            What::Window(id) => {
                let Some(window) = windows.iter().find(|w| w.id == id) else { return Look::Gone("its window was closed".into()) };
                if window.minimised {
                    return Look::Unseen(at, "its window is minimised".into());
                }
                if guard::persons(window).is_some() {
                    return Look::Unseen(at, "it shows something that is the person's own".into());
                }
                match self.desk.portrait(id) {
                    Ok(Some(picture)) => picture,
                    // Where it can only be seen as the screen shows it, it
                    // must be the one on top. Its own menus belong to it.
                    Ok(None) => match windows.iter().take_while(|w| w.id != id).find(|w| !w.shell && !w.minimised && !(w.popup && w.pid == window.pid && guard::persons(w).is_none()) && !w.rect.meet(&window.rect).empty()) {
                        Some(_) => return Look::Unseen(at, "another window covers it".into()),
                        None => match self.desk.capture(window.rect) {
                            Ok(picture) => picture,
                            Err(why) => return Look::Unseen(at, why),
                        },
                    },
                    Err(why) => return Look::Unseen(at, why),
                }
            }
            What::Screen(rect) => match self.desk.capture(rect) {
                Ok(mut picture) => {
                    for w in windows.iter().filter(|w| !w.minimised && (self.own.contains(&w.pid) || guard::persons(w).is_some())) {
                        cover(&mut picture, &rect, &w.rect);
                    }
                    picture
                }
                Err(why) => return Look::Unseen(at, why),
            },
        };
        let picture = match self.crop {
            Some([x, y, w, h]) => picture.cut(Rect::new(x, y, w, h)),
            None => picture,
        };
        if picture.w == 0 || picture.h == 0 {
            return Look::Unseen(at, "nothing of it is on the screen".into());
        }
        let small = match self.wide {
            Some(wide) => picture.within(wide),
            None => picture,
        };
        match RgbImage::from_raw(small.w, small.h, small.rgb) {
            Some(image) => Look::New(at, image),
            None => Look::Same(at),
        }
    }
}

/// Takes a window out of the picture of a screen.
fn cover(picture: &mut Picture, all: &Rect, window: &Rect) {
    let part = window.meet(all);
    if part.empty() || all.empty() {
        return;
    }
    let (kx, ky) = (f64::from(picture.w) / f64::from(all.w), f64::from(picture.h) / f64::from(all.h));
    let px = |v: i32, k: f64, most: u32| ((f64::from(v) * k) as usize).min(most as usize);
    let (left, right) = (px(part.x - all.x, kx, picture.w), px(part.x - all.x + part.w, kx, picture.w));
    for y in px(part.y - all.y, ky, picture.h)..px(part.y - all.y + part.h, ky, picture.h) {
        let row = y * picture.w as usize;
        picture.rgb[(row + left) * 3..(row + right) * 3].fill(0);
    }
}

impl Views for Shown {
    fn next(&mut self) -> Look {
        std::thread::sleep(self.next.saturating_duration_since(Instant::now()));
        self.next = Instant::now() + APART;
        self.look()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_the_persons_own_is_not_in_the_picture_of_a_screen() {
        let all = Rect::new(-100, 0, 200, 100);
        let mut picture = Picture { w: 100, h: 50, rgb: vec![9; 100 * 50 * 3] };
        cover(&mut picture, &all, &Rect::new(-120, 20, 60, 20));
        let at = |x: usize, y: usize| picture.rgb[(y * 100 + x) * 3];
        assert_eq!([at(0, 9), at(0, 10), at(19, 19), at(20, 15), at(10, 20)], [9, 0, 0, 9, 9]);
        cover(&mut picture, &all, &Rect::new(500, 500, 10, 10));
        assert!(means("Rain - Player (VLC)", "vlc") && !means("Rain - Player (VLC)", "") && !means("Notes", "vlc"));
    }
}
