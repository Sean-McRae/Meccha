//! Originals a look found, kept on this machine for the next one.
//!
//! Finding the real thing is most of a look: a minute of searching, pages
//! that refuse, sheets to go through. What was found once is found: work on
//! the same kind of thing starts with it, whichever model runs then, and the
//! sites are not asked again. It is an offer like any search result: whoever
//! looks still says whether these are the thing this request is about.
//!
//! One folder a find in `<config>/originals/`: the pictures as they were on
//! the web, and `find.json` with the words and pages. Only the person's own
//! folder is used, never one a repository brings.

use crate::tools::{ToolContext, ToolOutcome};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// A picture as a result lists it: `N. file · 30×90 · … · on PAGE`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub path: PathBuf,
    pub size: (f64, f64),
    pub page: String,
    pub about: String,
}

const FINDS: usize = 200;
const MOST: usize = 30;
/// How many are named to whoever decides what to look for.
const NAMED: usize = 40;
/// Of one picture, and of all of a find.
const PICTURE_BYTES: u64 = 8 << 20;
const FIND_BYTES: u64 = 40 << 20;
/// Things change; after this a look starts over.
const FRESH: Duration = Duration::from_secs(60 * 60 * 24 * 60);

#[derive(Serialize, Deserialize)]
struct Find {
    words: String,
    pictures: Vec<Kept>,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    file: String,
    size: (f64, f64),
    page: String,
    about: String,
}

fn terms(words: &str) -> BTreeSet<String> {
    crate::research::rank::content_terms(words).into_iter().collect()
}

/// How much of a new look's words a find already answers.
fn overlap(new: &BTreeSet<String>, kept: &BTreeSet<String>) -> f64 {
    new.intersection(kept).count() as f64 / new.len().max(1) as f64
}

fn finds(root: &Path) -> Vec<(PathBuf, Find, SystemTime)> {
    let read = |dir: PathBuf| {
        let file = dir.join("find.json");
        let when = std::fs::metadata(&file).ok()?.modified().ok()?;
        Some((dir, serde_json::from_slice(&std::fs::read(file).ok()?).ok()?, when))
    };
    std::fs::read_dir(root).into_iter().flatten().flatten().filter_map(|e| read(e.path())).collect()
}

/// Keep a set of originals under the words they were looked for with.
pub fn keep(config_dir: &Path, words: &str, set: &[Shown]) -> std::io::Result<()> {
    let root = config_dir.join("originals");
    let new = terms(words);
    // The same find again takes the place of the old one.
    let mut old = finds(&root);
    for (dir, _, _) in old.iter().filter(|(_, f, _)| terms(&f.words) == new) {
        std::fs::remove_dir_all(dir)?;
    }
    old.retain(|(dir, _, _)| dir.exists());
    old.sort_by_key(|(_, _, when)| *when);
    for (dir, _, _) in old.iter().take((old.len() + 1).saturating_sub(FINDS)) {
        std::fs::remove_dir_all(dir)?;
    }
    let dir = root.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir)?;
    let (mut all, mut pictures) = (0, Vec::new());
    for (n, s) in set.iter().take(MOST).enumerate() {
        let bytes = std::fs::metadata(&s.path).map_or(u64::MAX, |m| m.len());
        if bytes > PICTURE_BYTES || all + bytes > FIND_BYTES {
            continue;
        }
        all += bytes;
        let name = s.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // Without the number it had on its first sheet.
        let name = name.split_once('-').filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit())).map_or(name.clone(), |(_, rest)| rest.to_string());
        let file = format!("{:02}-{name}", n + 1);
        std::fs::copy(&s.path, dir.join(&file))?;
        pictures.push(Kept { file, size: s.size, page: s.page.clone(), about: s.about.clone() });
    }
    crate::durable::write_atomic(&dir.join("find.json"), &serde_json::to_vec_pretty(&Find { words: words.to_string(), pictures })?, Some(0o600))
}

/// The finds that may still be shown, newest first.
fn fresh(config_dir: &Path) -> Vec<(PathBuf, Find, SystemTime)> {
    let now = SystemTime::now();
    let mut all = finds(&config_dir.join("originals"));
    all.retain(|(_, f, when)| now.duration_since(*when).is_ok_and(|age| age < FRESH) && !f.pictures.is_empty());
    all.sort_by_key(|(_, _, when)| std::cmp::Reverse(*when));
    all
}

/// What is kept, for whoever can tell by its meaning whether it is the thing
/// asked for: the same thing is rarely looked for in the same words.
pub fn kept(config_dir: &Path) -> Vec<(PathBuf, String)> {
    fresh(config_dir).into_iter().take(NAMED).map(|(dir, f, _)| (dir, format!("{} ({} pictures)", crate::first_look::clip(&f.words, 160), f.pictures.len()))).collect()
}

/// The find in `chosen`, or else the nearest for these words, as a search
/// would have brought it.
pub fn offer(ctx: &ToolContext, words: &str, chosen: Option<&Path>) -> Option<ToolOutcome> {
    let new = terms(words);
    let (dir, find, _) = fresh(&ctx.config_dir)
        .into_iter()
        .map(|(d, f, _)| { let o = if chosen == Some(d.as_path()) { 2.0 } else { overlap(&new, &terms(&f.words)) }; (d, f, o) })
        .filter(|(_, _, o)| *o >= 0.6)
        .max_by(|a, b| a.2.total_cmp(&b.2))?;
    let to = crate::tools::pictures::folder(ctx, words).ok()?;
    let mut out = String::new();
    let (mut images, mut read) = (Vec::new(), Vec::new());
    for k in &find.pictures {
        // A name only: never a way out of the folder.
        let name = Path::new(&k.file).file_name()?.to_string_lossy().into_owned();
        let Some(img) = std::fs::read(dir.join(&name)).ok().and_then(|b| { std::fs::write(to.join(&name), &b).ok()?; image::load_from_memory(&b).ok() }) else { continue };
        images.push(img.to_rgba8());
        read.push(to.join(&name));
        let about = if k.about.is_empty() { String::new() } else { format!(" · {}", k.about) };
        out.push_str(&format!("{}. {name} · {}×{}{about} · on {}\n", images.len(), k.size.0, k.size.1, k.page));
    }
    let sheet = crate::research::pictures::sheet(&images)?;
    std::fs::write(to.join("sheet.png"), &sheet).ok()?;
    ctx.state.read_files.lock().unwrap().extend(read);
    let image = crate::tools::paint::attach(sheet, to.join("sheet.png").display().to_string());
    Some(ToolOutcome { output: format!("Found in an earlier look, for: {}\n\n{} pictures, numbered as on the attached sheet and saved as they are on the web in {}:\n{out}", find.words, images.len(), to.display()), is_error: false, image, further: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_look_found_is_offered_to_the_next_one_like_it() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let set: Vec<Shown> = (0..4u8).map(|i| {
            let path = dir.path().join(format!("0{i}-lamp-{i}.png"));
            image::RgbaImage::from_fn(30, 40, |x, y| image::Rgba([x as u8 * i, y as u8, 9, 255])).save(&path).unwrap();
            Shown { path, size: (30.0, 40.0), page: "https://a.example/lamps".into(), about: format!("Lamp {i}") }
        }).collect();
        keep(&ctx.config_dir, "Akari paper lamps, museum archive of all lamps", &set).unwrap();
        keep(&ctx.config_dir, "all lamps: museum archive of Akari paper lamps", &set).unwrap();
        assert_eq!(finds(&ctx.config_dir.join("originals")).len(), 1, "the same words are one find");
        assert!(offer(&ctx, "Kyoto train timetable", None).is_none());
        // By its name in the list it is found in any words.
        let named = kept(&ctx.config_dir);
        assert!(named.len() == 1 && named[0].1.ends_with("(4 pictures)"), "{named:?}");
        assert!(offer(&ctx, "japanese light sculptures", Some(&named[0].0)).is_some());
        let found = offer(&ctx, "Akari lamps", None).unwrap();
        assert!(found.image.is_some() && !found.is_error);
        let again = crate::first_look::shown(&found.output);
        assert_eq!(again.len(), 4, "{}", found.output);
        assert_eq!((again[2].about.as_str(), again[2].page.as_str(), again[2].size), ("Lamp 2", "https://a.example/lamps", (30.0, 40.0)));
        assert!(again.iter().all(|s| s.path.is_file()));
    }
}
