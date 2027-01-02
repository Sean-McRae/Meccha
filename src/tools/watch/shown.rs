//! What is on the desktop, watched along: one window, also where others cover
//! it, or a screen. Nothing is raised, moved or focused for it, and what is
//! the person's own (a password manager, a question of the system) is not in
//! the pictures.

use super::along::{Opens, Source};
use crate::tools::computer;
use image::RgbImage;
use meccha_desk::{guard, Backend, Desk, Picture, Rect, Screen, Window};
use meccha_watch::stream::{Look, Views};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Between two pictures: of a look, and of a film, where what moves is to
/// move smoothly.
const APART: Duration = Duration::from_millis(80);
const FILMED: Duration = Duration::from_millis(33);
/// As wide as a look needs it.
pub(super) const WIDE: u32 = 640;

const SEALED: &str = "its program forbids pictures of it, and the system gives none";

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

/// Where on the desktop the newest picture is from, and how large it is.
pub(in crate::tools) type Sits = Arc<Mutex<Option<(Rect, (u32, u32))>>>;

/// A window or a screen that was found.
pub(in crate::tools) struct Found {
    /// Its name for the person. Of several windows that are called the same,
    /// with a number.
    pub name: String,
    pub opens: Opens,
    pub sits: Sits,
    /// The window's own number; none for a screen.
    pub window: Option<u64>,
    /// Other windows the same words would have fitted.
    pub others: Vec<String>,
    /// What of it is not to be seen in the pictures, and why.
    pub note: String,
}

/// As large as a film is made here: like the main screen, and no larger than
/// is of use to somebody who looks at it.
pub(in crate::tools) async fn room() -> (u32, u32) {
    const USUAL: (u32, u32) = (1920, 1080);
    const MOST: (f64, f64) = (2560.0, 1440.0);
    let Ok(backend) = computer::pick(&serde_json::json!({})) else { return USUAL };
    if backend == Backend::Wayland {
        return USUAL;
    }
    let screen = tokio::task::spawn_blocking(move || meccha_desk::open(&backend)?.screens().map(|all| all.into_iter().next()));
    let Ok(Ok(Ok(Some(screen)))) = tokio::time::timeout(Duration::from_secs(5), screen).await else { return USUAL };
    // macOS counts fewer points than its pictures have.
    let finer = if cfg!(target_os = "macos") { screen.scale.max(1.0) } else { 1.0 };
    let (w, h) = (f64::from(screen.rect.w) * finer, f64::from(screen.rect.h) * finer);
    if w < 320.0 || h < 200.0 {
        return USUAL;
    }
    let part = (MOST.0 / w).min(MOST.1 / h).min(1.0);
    ((w * part).round() as u32, (h * part).round() as u32)
}

/// The window or screen a call names, and how it is opened. Its pictures are
/// at most `wide`; `None`: as large as it is, for a film. Who looks does not
/// look at Meccha itself, which would be news without end; a film shows it
/// like any other window.
pub(in crate::tools) async fn find(source: &Source, crop: Option<[i32; 4]>, wide: Option<u32>) -> Result<Found, String> {
    let backend = computer::pick(&serde_json::json!({}))?;
    if backend == Backend::Wayland {
        return Err("This desktop (Wayland) lets no program look at windows or screens all the time.".into());
    }
    let (source, on, film) = (source.clone(), backend.clone(), wide.is_none());
    // A desktop stays on the thread it was opened on.
    let Chosen { name, what, others, note } = tokio::task::spawn_blocking(move || {
        let mut desk = meccha_desk::open(&on)?;
        let own = if film { Vec::new() } else { desk.own() };
        choose(desk.as_mut(), &source, &own)
    }).await.map_err(|e| e.to_string())??;
    let window = if let What::Window(id) = what { Some(id) } else { None };
    let sits = Sits::default();
    let tells = sits.clone();
    let opens: Opens = Box::new(move || {
        let mut desk = meccha_desk::open(&backend)?;
        let own = if film { Vec::new() } else { desk.own() };
        Ok(Box::new(Shown { desk, own, what, crop, wide, sits: tells, next: Instant::now() }) as Box<dyn Views>)
    });
    Ok(Found { name, opens, sits, window, others, note })
}

struct Chosen {
    name: String,
    what: What,
    others: Vec<String>,
    note: String,
}

/// The screens with their numbers, which are those Computer counts by.
fn listed(screens: &[Screen]) -> String {
    let all: Vec<String> = screens.iter().enumerate().map(|(n, s)| format!("\"screen {}\" ({}, {}x{})", n + 1, s.name, s.rect.w, s.rect.h)).collect();
    all.join(", ") + if all.len() > 1 { ", and \"all screens\"" } else { "" }
}

/// A screen by its number or its name, "all" as they stand beside each other,
/// or the main one where nothing is said.
fn screen(screens: &[Screen], name: &str) -> Option<(String, Rect)> {
    let called = |n: usize| if screens.len() > 1 { format!("screen {} ({})", n + 1, screens[n].name) } else { "the screen".into() };
    let found = match name {
        "all" => return Some((if screens.len() > 1 { "all screens".into() } else { "the screen".into() }, screens.iter().map(|s| s.rect).reduce(|a, b| a.join(&b))?)),
        "" => screens.iter().position(|s| s.main).unwrap_or(0),
        name => name.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|n| *n < screens.len()).or_else(|| screens.iter().position(|s| s.name.to_lowercase().contains(&name.to_lowercase())))?,
    };
    Some((called(found), screens.get(found)?.rect))
}

/// What does not show in the pictures of a screen.
fn left_out(windows: &[Window], own: &[u32], place: &Rect) -> String {
    let all: Vec<&Window> = windows.iter().filter(|w| !w.minimised && !w.rect.meet(place).empty()).collect();
    let named = |which: &dyn Fn(&Window) -> bool| {
        let mut names: Vec<&str> = all.iter().filter(|w| which(w)).map(|w| w.program.as_str()).collect();
        names.dedup();
        names.join(", ")
    };
    let (kept, sealed) = (named(&|w| guard::persons(w).is_some()), named(&|w| w.sealed && !own.contains(&w.pid)));
    let mut out = String::new();
    if all.iter().any(|w| own.contains(&w.pid)) {
        out += " Meccha's own window is black in it.";
    }
    if !kept.is_empty() {
        out += &format!(" {kept} is black in it: that is the person's own.");
    }
    if !sealed.is_empty() {
        out += &format!(" {sealed} cannot be seen in it: the program forbids pictures of it.");
    }
    out
}

/// `own`: the processes whose windows are left out.
fn choose(desk: &mut dyn Desk, source: &Source, own: &[u32]) -> Result<Chosen, String> {
    if let Source::Screen(name) = source {
        let screens = desk.screens()?;
        let (name, place) = screen(&screens, name).ok_or_else(|| format!("There is no screen \"{name}\". There is {}.", listed(&screens)))?;
        let note = desk.windows().map(|all| left_out(&all, own, &place)).unwrap_or_default();
        return Ok(Chosen { name, what: What::Screen(place), others: Vec::new(), note });
    }
    let Source::Window(asked) = source else { return Err("That is no window.".into()) };
    let windows: Vec<Window> = desk.windows()?.into_iter().filter(|w| !w.shell && !w.popup && !own.contains(&w.pid)).collect();
    let hits = meant(&windows, &desk.own(), asked);
    let Some(window) = hits.first() else {
        let screens = desk.screens().unwrap_or_default();
        // A screen by its bare name.
        if let Some((name, place)) = screens.iter().find(|s| s.name.eq_ignore_ascii_case(asked.trim())).and_then(|s| screen(&screens, &s.name)) {
            return Ok(Chosen { name, what: What::Screen(place), others: Vec::new(), note: left_out(&windows, own, &place) });
        }
        let names: Vec<String> = windows.iter().take(20).map(|w| told_apart(w, &windows)).collect();
        let more = if screens.len() > 1 { format!(" Screens: {}.", listed(&screens)) } else { String::new() };
        return Err(format!("No window is called \"{asked}\". Open are: {}.{more}", if names.is_empty() { "none".into() } else { names.join("; ") }));
    };
    if let Some(why) = guard::persons(window) {
        return Err(format!("{why}."));
    }
    if window.sealed {
        return Err(format!("{}: {SEALED}.", told_apart(window, &windows)));
    }
    let others = hits[1..].iter().take(20).map(|w| told_apart(w, &windows)).collect();
    Ok(Chosen { name: told_apart(window, &windows), what: What::Window(window.id), others, note: String::new() })
}

/// [`fitting`], with Meccha's own windows (`mine`) only where no other fits:
/// their title may hold the very words of the request. A number counts all.
fn meant(windows: &[Window], mine: &[u32], asked: &str) -> Vec<Window> {
    let numbered = asked.trim().rsplit_once(" #").is_some_and(|(_, n)| n.parse::<usize>().is_ok());
    let (ours, others): (Vec<Window>, Vec<Window>) = windows.iter().cloned().partition(|w| !numbered && mine.contains(&w.pid));
    let hits = fitting(&others, asked);
    let hits = if hits.is_empty() { fitting(&ours, asked) } else { hits };
    hits.into_iter().cloned().collect()
}

/// The windows these words fit best, the topmost first: a title, a program,
/// or both as they are told. "#2" behind it means the second of them.
fn fitting<'a>(windows: &'a [Window], asked: &str) -> Vec<&'a Window> {
    let asked = asked.trim();
    let (asked, number) = match asked.rsplit_once(" #").and_then(|(name, n)| Some((name.trim(), n.parse::<usize>().ok()?))) {
        Some((name, n)) if !windows.iter().any(|w| w.title == asked) => (name, Some(n)),
        _ => (asked, None),
    };
    let wanted = asked.to_lowercase();
    let plain = wanted.replace(['"', '(', ')'], " ");
    let several = plain.split_whitespace().count() > 1;
    let tests: [&dyn Fn(&Window) -> bool; 6] = [
        &|w| w.title.to_lowercase() == wanted,
        &|w| called(w).to_lowercase() == wanted,
        &|w| w.program.to_lowercase() == wanted,
        &|w| several && plain.split_whitespace().all(|word| w.title.to_lowercase().contains(word) || w.program.to_lowercase().contains(word)),
        &|w| guard::same_program(&w.program, asked),
        &|w| w.title.to_lowercase().contains(&wanted),
    ];
    if plain.trim().is_empty() {
        return Vec::new();
    }
    let mut hits = tests.iter().map(|fits| windows.iter().filter(|w| fits(w)).collect::<Vec<_>>()).find(|hits| !hits.is_empty()).unwrap_or_default();
    if let Some(n) = number {
        // They keep their numbers, whichever lies on top.
        hits.sort_by_key(|w| w.id);
        return hits.get(n.wrapping_sub(1)).copied().into_iter().collect();
    }
    hits
}

/// What a window is called; with a number where others are called the same.
fn told_apart(w: &Window, all: &[Window]) -> String {
    let name = called(w);
    let mut same: Vec<u64> = all.iter().filter(|o| called(o) == name).map(|o| o.id).collect();
    same.sort_unstable();
    match same.iter().position(|id| *id == w.id) {
        Some(n) if same.len() > 1 => format!("{name} #{}", n + 1),
        _ => name,
    }
}

fn called(w: &Window) -> String {
    let title: String = w.title.chars().take(60).collect();
    if title.is_empty() || title == w.program { w.program.clone() } else { format!("{title} ({})", w.program) }
}

struct Shown {
    desk: Box<dyn Desk>,
    /// The processes whose windows are not in the picture: Meccha's own where
    /// it looks, none in a film.
    own: Vec<u32>,
    what: What,
    crop: Option<[i32; 4]>,
    wide: Option<u32>,
    sits: Sits,
    next: Instant,
}

impl Shown {
    /// Menus and lists that drop down are windows of their own.
    fn with_menus(&mut self, mut picture: Picture, window: &Window, all: &[Window]) -> Picture {
        // The one on top comes first.
        for menu in all.iter().rev().filter(|m| m.popup && !m.minimised && m.pid == window.pid && m.id != window.id && !m.rect.meet(&window.rect).empty() && guard::persons(m).is_none()) {
            if let Ok(Some(open)) = self.desk.portrait(menu.id) {
                lay(&mut picture, &window.rect, &open, &menu.rect);
            }
        }
        picture
    }

    fn look(&mut self) -> Look {
        let at = Instant::now();
        let windows = match self.desk.windows() {
            Ok(windows) => windows,
            Err(why) => return Look::Unseen(at, why),
        };
        let (picture, from) = match self.what {
            What::Window(id) => {
                let Some(window) = windows.iter().find(|w| w.id == id) else { return Look::Gone("its window was closed".into()) };
                if window.minimised {
                    return Look::Unseen(at, "its window is minimised".into());
                }
                if guard::persons(window).is_some() {
                    return Look::Unseen(at, "it shows something that is the person's own".into());
                }
                if window.sealed {
                    return Look::Unseen(at, SEALED.into());
                }
                let picture = match self.desk.portrait(id) {
                    Ok(Some(picture)) => self.with_menus(picture, window, &windows),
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
                };
                (picture, window.rect)
            }
            // The system's own question, or its lock: of that it gives no
            // picture, or a black one.
            What::Screen(rect) => match self.desk.closed().map_or_else(|| self.desk.capture(rect), Err) {
                Ok(mut picture) => {
                    for w in windows.iter().filter(|w| !w.minimised && (self.own.contains(&w.pid) || guard::persons(w).is_some())) {
                        cover(&mut picture, &rect, &w.rect);
                    }
                    (picture, rect)
                }
                Err(why) => return Look::Unseen(at, why),
            },
        };
        *self.sits.lock().unwrap_or_else(|p| p.into_inner()) = Some((from, (picture.w, picture.h)));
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

/// Puts the picture of a menu into that of its window, what reaches out of it
/// cut off. On a fine screen both have more points than the desktop counts;
/// where they do not have as many more, there is no saying where it belongs.
fn lay(picture: &mut Picture, window: &Rect, open: &Picture, menu: &Rect) {
    if window.empty() || menu.empty() {
        return;
    }
    let (kx, ky) = (f64::from(picture.w) / f64::from(window.w), f64::from(picture.h) / f64::from(window.h));
    let at = |v: i32, k: f64| (f64::from(v) * k).round() as i32;
    if (open.w as i32 - at(menu.w, kx)).abs() <= 2 && (open.h as i32 - at(menu.h, ky)).abs() <= 2 {
        picture.lay(open, at(menu.x - window.x, kx), at(menu.y - window.y, ky));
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
        self.next = Instant::now() + if self.wide.is_some() { APART } else { FILMED };
        self.look()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_that_are_called_the_same_are_told_apart() {
        let one = |id, title: &str, program: &str| Window { id, title: title.into(), program: program.into(), ..Window::default() };
        // The topmost first.
        let all = [one(9, "Letter", "Writer"), one(3, "Notes", "Writer"), one(4, "Letter", "Writer"), one(5, "Letter to Ada", "Mail"), one(6, "", "Player")];
        let ids = |asked: &str| fitting(&all, asked).iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!([ids("letter"), ids("writer"), ids("Letter (Writer)"), ids("to ada"), ids("Writer \"Notes\""), ids("player")], [vec![9, 4], vec![9, 3, 4], vec![9, 4], vec![5], vec![3], vec![6]]);
        assert_eq!([ids("Letter (Writer) #1"), ids("Letter (Writer) #2"), ids("Letter #3"), ids("Editor"), ids(" ")], [vec![4], vec![9], vec![], vec![], vec![]]);
        assert_eq!([told_apart(&all[0], &all), told_apart(&all[1], &all), told_apart(&all[2], &all)], ["Letter (Writer) #2", "Notes (Writer)", "Letter (Writer) #1"]);
    }

    #[test]
    fn mecchas_own_window_is_filmed_when_it_is_the_one_meant() {
        let one = |id, title: &str, program: &str, pid| Window { id, title: title.into(), program: program.into(), pid, ..Window::default() };
        let all = [one(1, "Film the notes", "Meccha", 7), one(2, "My notes", "Writer", 8), one(3, "Shell", "Terminal", 7), one(4, "Shell", "Terminal", 9)];
        let ids = |asked: &str| meant(&all, &[7], asked).iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!([ids("notes"), ids("meccha"), ids("shell"), ids("Shell (Terminal) #1"), ids("Shell (Terminal) #2"), ids("mail")], [vec![2], vec![1], vec![4], vec![3], vec![4], vec![]]);
    }

    #[test]
    fn a_screen_is_found_by_its_number_or_name_and_all_of_them_are_one_place() {
        let one = |name: &str, x: i32, w: i32, main| Screen { name: name.into(), rect: Rect::new(x, 0, w, 800), scale: 1.0, main };
        let all = [one("DP-2", 0, 1280, true), one("HDMI-1", -1000, 1000, false)];
        let at = |name: &str| screen(&all, name).map(|(name, rect)| (name, rect.x, rect.w));
        assert_eq!([at(""), at("1"), at("2"), at("hdmi-1"), at("dp-2")], [Some(("screen 1 (DP-2)".to_string(), 0, 1280)), at(""), Some(("screen 2 (HDMI-1)".into(), -1000, 1000)), at("2"), at("")]);
        assert_eq!((at("all"), at("3"), at("vga")), (Some(("all screens".into(), -1000, 2280)), None, None));
        assert_eq!((listed(&all), listed(&all[..1])), ("\"screen 1\" (DP-2, 1280x800), \"screen 2\" (HDMI-1, 1000x800), and \"all screens\"".into(), "\"screen 1\" (DP-2, 1280x800)".to_string()));
        assert_eq!(screen(&all[..1], "all").unwrap().0, "the screen");
        // What is black in its pictures is said before they are made.
        let window = |program: &str, pid, x| Window { program: program.into(), pid, rect: Rect::new(x, 0, 100, 100), ..Window::default() };
        let windows = [window("Meccha", 7, 0), Window { sealed: true, ..window("Player", 8, 50) }, window("Notes", 9, 50), Window { sealed: true, ..window("Cinema", 10, -900) }];
        let said = left_out(&windows, &[7], &all[0].rect);
        assert!(said.contains("Meccha's own window is black") && said.contains("Player cannot be seen") && !said.contains("Notes") && !said.contains("Cinema"), "{said}");
        assert_eq!(left_out(&windows[2..3], &[7], &all[0].rect), "");
    }

    #[test]
    fn a_menu_is_laid_into_its_window_also_on_a_fine_screen() {
        let (window, menu) = (Rect::new(100, 50, 40, 30), Rect::new(110, 60, 10, 5));
        for k in [1u32, 2] {
            let plain = |r: &Rect, v: u8| Picture { w: r.w as u32 * k, h: r.h as u32 * k, rgb: vec![v; (r.w as u32 * k * r.h as u32 * k * 3) as usize] };
            let mut picture = plain(&window, 9);
            lay(&mut picture, &window, &plain(&menu, 200), &menu);
            let at = |x: u32, y: u32| picture.rgb[((y * picture.w + x) * 3) as usize];
            assert_eq!([at(10 * k - 1, 10 * k), at(10 * k, 10 * k), at(20 * k - 1, 15 * k - 1), at(20 * k, 10 * k), at(10 * k, 15 * k)], [9, 200, 200, 9, 9], "{k}");
            // One that reaches out of the window is cut at its edge.
            let out = Rect::new(135, 60, 10, 5);
            lay(&mut picture, &window, &plain(&out, 100), &out);
            assert_eq!([picture.rgb[((10 * k * picture.w + 40 * k - 1) * 3) as usize], picture.rgb[((11 * k * picture.w) * 3) as usize]], [100, 9], "{k}");
        }
        let mut picture = Picture { w: 80, h: 60, rgb: vec![9; 80 * 60 * 3] };
        lay(&mut picture, &window, &Picture { w: 10, h: 5, rgb: vec![200; 150] }, &menu);
        assert!(picture.rgb.iter().all(|v| *v == 9), "a menu of another scale is left out");
    }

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
