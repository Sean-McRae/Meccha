//! Exact facts about a file, and the exact differences between two.
//!
//! A model that looks at something gets an impression; it cannot tell how
//! far its own version is from the real thing, or where. This crate answers
//! both with numbers it computed: [`measure`] says what is in one file,
//! [`compare`] what differs between two, biggest difference first, until
//! nothing does. [`compare_with_examples`] measures an original against several
//! real ones and says where it falls outside what they share. The kind of file decides how ([`Kind`]); the caller never
//! has to say what the work is about.

mod copies;
mod data;
mod folder;
mod picture;
mod set;
mod sound;
mod text;

use std::path::{Path, PathBuf};

pub use copies::originals;

/// Several pictures of any size in one, to look at together.
pub fn contact_sheet(files: &[&[u8]]) -> Option<Vec<u8>> {
    picture::tiles(files)
}

/// At most this many differences are listed; fixing the biggest changes the
/// rest.
pub const TOP: usize = 5;
/// Files larger than this are compared by size and bytes only.
const MAX_BYTES: u64 = 64 << 20;
const MAX_EXAMPLES: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Options {
    /// x, y, width, height (pictures) or first line, last line (text).
    pub region: Option<[u32; 4]>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub text: String,
    /// A PNG to look at: the two versions side by side and where they differ.
    pub picture: Option<Vec<u8>>,
    /// Nothing differs.
    pub same: bool,
    /// Against several examples: nothing measured sets it apart from them.
    pub fits: bool,
    /// 0 to 1.
    pub likeness: f64,
}

impl Report {
    fn new(text: String, likeness: f64, same: bool) -> Self {
        Self { text, picture: None, same, fits: same, likeness }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Folder,
    Picture,
    Sound,
    Data,
    Text,
    Bytes,
}

pub fn kind_of(path: &Path, bytes: &[u8]) -> Kind {
    if path.is_dir() {
        return Kind::Folder;
    }
    if image::guess_format(bytes).is_ok_and(|f| f.reading_enabled()) {
        return Kind::Picture;
    }
    if sound::is_wav(bytes) {
        return Kind::Sound;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if data::parse(path, text).is_some() => Kind::Data,
        Ok(text) if !text.contains('\0') => Kind::Text,
        _ => Kind::Bytes,
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    if path.is_dir() {
        return Ok(Vec::new());
    }
    let size = std::fs::metadata(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?.len();
    if size > MAX_BYTES {
        return Err(format!("{} is {} MB; the limit is {} MB. Compare a part of it.", path.display(), size >> 20, MAX_BYTES >> 20));
    }
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// What is in this file, exactly.
pub fn measure(path: &Path, options: &Options) -> Result<Report, String> {
    let bytes = read(path)?;
    match kind_of(path, &bytes) {
        Kind::Folder => folder::measure(path),
        Kind::Picture => picture::measure(&bytes, options),
        Kind::Sound => sound::measure(&bytes),
        Kind::Data | Kind::Text => Ok(text::measure(std::str::from_utf8(&bytes).unwrap_or_default(), options)),
        Kind::Bytes => Ok(Report::new(format!("{} bytes, not a picture, sound or text this tool reads", bytes.len()), 1.0, true)),
    }
}

/// How `result` differs from `reference`, biggest difference first.
pub fn compare(reference: &Path, result: &Path, options: &Options) -> Result<Report, String> {
    let (a, b) = (read(reference)?, read(result)?);
    let (ka, kb) = (kind_of(reference, &a), kind_of(result, &b));
    if ka == Kind::Folder && kb == Kind::Folder {
        return folder::compare(reference, result);
    }
    if a == b && ka == kb {
        return Ok(Report::new("Identical: every byte is the same.".to_string(), 1.0, true));
    }
    let utf8 = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match (ka, kb) {
        (Kind::Picture, Kind::Picture) => picture::compare(&a, &b, options),
        (Kind::Sound, Kind::Sound) => sound::compare(&a, &b),
        (Kind::Data, Kind::Data) => Ok(data::compare((reference, &utf8(&a)), (result, &utf8(&b)))),
        (Kind::Data | Kind::Text, Kind::Data | Kind::Text) => Ok(text::compare(&utf8(&a), &utf8(&b), options)),
        _ if ka != kb => Ok(Report::new(format!("Different kinds of thing: the reference is {}, the result is {}.", name(ka), name(kb)), 0.0, false)),
        _ => {
            let same = a.iter().zip(&b).filter(|(x, y)| x == y).count();
            let first = a.iter().zip(&b).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
            let likeness = same as f64 / a.len().max(b.len()).max(1) as f64;
            Ok(Report::new(format!("Bytes: reference {}, result {}. First difference at byte {first}; {:.1}% of bytes agree.", a.len(), b.len(), likeness * 100.0), likeness, false))
        }
    }
}

/// The files among `examples` that are of `kind` (or of the kind most of
/// them are); a folder stands for the files in it.
fn gather(examples: &[PathBuf], not: Option<&Path>, kind: Option<Kind>) -> Result<(Kind, Vec<(PathBuf, Vec<u8>)>), String> {
    let mut files = Vec::new();
    for path in examples {
        if path.is_dir() {
            let mut inside: Vec<PathBuf> = std::fs::read_dir(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?.flatten().map(|e| e.path()).filter(|p| p.is_file() && Some(p.as_path()) != not).collect();
            inside.sort();
            files.extend(inside);
        } else {
            files.push(path.clone());
        }
    }
    let class = |k: Kind| if k == Kind::Data { Kind::Text } else { k };
    let read: Vec<(Kind, PathBuf, Vec<u8>)> = files.into_iter().take(MAX_EXAMPLES).filter_map(|p| read(&p).ok().map(|b| (class(kind_of(&p, &b)), p, b))).collect();
    let kind = kind.map(class).or_else(|| [Kind::Picture, Kind::Sound, Kind::Text].into_iter().max_by_key(|k| read.iter().filter(|(r, _, _)| r == k).count())).unwrap_or(Kind::Text);
    let read: Vec<_> = read.into_iter().filter(|(k, _, _)| *k == kind).map(|(_, p, b)| (p, b)).collect();
    if read.is_empty() { Err(format!("no example is {}", name(kind))) } else { Ok((kind, read)) }
}

/// What several real examples share, for whoever will make another one.
pub fn measure_examples(examples: &[PathBuf]) -> Result<Report, String> {
    let (kind, read) = gather(examples, None, None)?;
    set::measure_set(&read, kind)
}

/// `result` against several real examples of the kind of thing it should be.
pub fn compare_with_examples(examples: &[PathBuf], result: &Path) -> Result<Report, String> {
    let mine = read(result)?;
    let (kind, read) = gather(examples, Some(result), Some(kind_of(result, &mine)))?;
    set::compare_set(&read, (&result.to_path_buf(), &mine), kind)
}

/// A row of real examples with `result` somewhere among them, nothing
/// labelled, for a judge who is to find the odd one out. Pictures only.
pub fn blind_row(examples: &[PathBuf], result: &Path, seed: u64) -> Result<(Report, usize), String> {
    let mine = read(result)?;
    if kind_of(result, &mine) != Kind::Picture {
        return Err("a row to judge by eye needs pictures".into());
    }
    let (_, mut real) = gather(examples, Some(result), Some(Kind::Picture))?;
    real.retain(|(_, bytes)| *bytes != mine);
    // Any six of them, in any order; five when each needs room.
    let large = picture::is_large(&mine);
    real.sort_by_key(|(p, _)| mix(seed, &p.to_string_lossy()));
    real.truncate(if large { 5 } else { 6 });
    if real.is_empty() {
        return Err("no real example besides it".into());
    }
    let place = (mix(seed, "place") % (real.len() as u64 + 1)) as usize;
    let mut row: Vec<&[u8]> = real.iter().map(|(_, b)| b.as_slice()).collect();
    row.insert(place, &mine);
    let how = if large { format!("{} pictures, three to a row, numbered 1 to {} as one reads", row.len(), row.len()) } else { format!("{} pictures in one row, numbered 1 to {} from the left", row.len(), row.len()) };
    let mut report = Report::new(format!("{how}. All but one are real."), 0.0, false);
    report.picture = if large { picture::tiles(&row) } else { picture::line_up(&row) };
    Ok((report, place + 1))
}

/// The example `mine` was taken from, when most of it still follows that one
/// step for step, whatever the colors.
pub fn taken_from(mine: &[u8], examples: &[PathBuf]) -> Option<(PathBuf, f64)> {
    let near = examples.iter().filter_map(|p| Some((p.clone(), picture::follows(mine, &std::fs::read(p).ok()?)?)));
    near.max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, share)| *share >= set::TAKEN)
}

/// Where a picture reads otherwise at a glance than all of `real` do.
pub fn at_a_glance(mine: &[u8], real: &[[f64; 3]]) -> Vec<String> {
    let Some(mine) = picture::glance(mine).filter(|_| real.len() >= 3) else { return Vec::new() };
    ["almost black", "clearly coloured", "one even tone with nothing to see"].iter().enumerate().filter_map(|(i, what)| {
        let (least, most) = real.iter().fold((f64::MAX, f64::MIN), |(l, m), r| (l.min(r[i]), m.max(r[i])));
        (mine[i] > most + 8.0 || mine[i] < least - 8.0).then(|| format!("{:.0}% of it is {what}, of the real ones {least:.0} to {most:.0}%", mine[i]))
    }).collect()
}

/// How a real one reads at a glance, for [`at_a_glance`].
pub fn glance(path: &Path) -> Option<[f64; 3]> {
    picture::glance(&std::fs::read(path).ok()?)
}

/// Pictures in one row at one scale, enlarged without blur.
pub fn row(pictures: &[Vec<u8>]) -> Option<Vec<u8>> {
    let all: Vec<&[u8]> = pictures.iter().map(Vec::as_slice).collect();
    if all.last().is_some_and(|p| all.len() > 1 && picture::is_large(p)) { picture::tiles(&all) } else { picture::line_up(&all) }
}

pub use picture::Change;

/// Pictures beside each other in one small one, to see at once how they
/// differ: the file, its type, width and height. At most about 530 tokens.
pub fn glimpse(pictures: &[Vec<u8>]) -> Option<(Vec<u8>, &'static str, u32, u32)> {
    picture::glimpse(&pictures.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

/// What a person can see differ between two looks at one thing.
pub fn change(before: &[u8], now: &[u8]) -> Option<Change> {
    picture::change(before, now)
}

fn mix(seed: u64, text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (seed, text).hash(&mut h);
    h.finish()
}

fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Folder => "a folder",
        Kind::Picture => "a picture",
        Kind::Sound => "a sound",
        Kind::Data => "structured data",
        Kind::Text => "text",
        Kind::Bytes => "a binary file",
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// Never round a difference away: 100% is only said when nothing differs.
fn percent(likeness: f64, same: bool) -> String {
    if same { "100%".to_string() } else { format!("{:.1}%", (likeness * 100.0).min(99.9)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("meccha-compare-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }
        fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A small figure: a red body with a dark outline on nothing.
    fn figure() -> RgbaImage {
        RgbaImage::from_fn(20, 30, |x, y| match (x, y) {
            (4..=15, 3..=26) if x == 4 || x == 15 || y == 3 || y == 26 => Rgba([60, 20, 20, 255]),
            (4..=15, 3..=26) => Rgba([200, 40 + (y as u8), 40, 255]),
            _ => Rgba([0, 0, 0, 0]),
        })
    }

    fn enlarge(img: &RgbaImage, n: u32) -> RgbaImage {
        RgbaImage::from_fn(img.width() * n, img.height() * n, |x, y| *img.get_pixel(x / n, y / n))
    }

    #[test]
    fn a_picture_is_the_same_however_far_it_was_enlarged() {
        let dir = Dir::new("scale");
        let (a, b) = (dir.put("a.png", png(&figure())), dir.put("b.png", png(&enlarge(&figure(), 7))));
        let r = compare(&a, &b, &Options::default()).unwrap();
        assert!(r.same && r.text.contains("Identical picture"), "{}", r.text);
        assert!(measure(&b, &Options::default()).unwrap().text.contains("20×30 (the file is enlarged 7×), drawn area 12×24 at x 4, y 3"));
    }

    #[test]
    fn few_wrong_pixels_are_all_spelled_out_and_fixing_them_makes_it_identical() {
        let dir = Dir::new("fixes");
        let mut wrong = figure();
        wrong.put_pixel(6, 10, Rgba([0, 0, 255, 255]));
        wrong.put_pixel(7, 10, Rgba([0, 0, 255, 255]));
        wrong.put_pixel(0, 0, Rgba([9, 9, 9, 255]));
        let (a, b) = (dir.put("a.png", png(&figure())), dir.put("b.png", png(&wrong)));
        let r = compare(&a, &b, &Options::default()).unwrap();
        assert!(!r.same && r.likeness < 1.0 && !r.text.contains("100%"));
        assert!(r.text.contains("y 10 x 6–7: #c83228 not #0000ff") && r.text.contains("y 0 x 0: clear not #090909"), "{}", r.text);
        assert!(r.text.contains("1 too many"), "{}", r.text);
        assert!(r.picture.is_some());
    }

    #[test]
    fn a_shift_and_a_mirror_are_named_as_the_one_reason() {
        let dir = Dir::new("shift");
        let a = dir.put("a.png", png(&figure()));
        let noisy = |x: u32, y: u32| Rgba([(x * 11) as u8, (y * 7) as u8, (x * y) as u8, 255]);
        let art = RgbaImage::from_fn(20, 30, |x, y| if (3..15).contains(&x) && (4..20).contains(&y) { noisy(x, y) } else { Rgba([0, 0, 0, 0]) });
        let moved = RgbaImage::from_fn(20, 30, |x, y| if x >= 2 && y >= 1 { *art.get_pixel(x - 2, y - 1) } else { Rgba([0, 0, 0, 0]) });
        let (p, q) = (dir.put("p.png", png(&art)), dir.put("q.png", png(&moved)));
        assert!(compare(&p, &q, &Options::default()).unwrap().text.contains("moved 2 right and 1 down"));
        let m = dir.put("m.png", png(&image::imageops::flip_horizontal(&art)));
        assert!(compare(&p, &m, &Options::default()).unwrap().text.contains("mirrored"));
        assert!(compare(&a, &p, &Options::default()).is_ok());
    }

    #[test]
    fn the_grid_spells_out_every_pixel() {
        let dir = Dir::new("grid");
        let a = dir.put("a.png", png(&figure()));
        let text = measure(&a, &Options { region: Some([3, 2, 4, 3]) }).unwrap().text;
        assert!(text.contains("#3c1414 ×4") && text.contains("#c82c28 ×2"), "{text}");
        assert!(text.contains("\n  2 ....\n  3 .AAA\n  4 .ABB"), "{text}");
        assert!(measure(&a, &Options { region: Some([99, 0, 4, 3]) }).is_err());
    }

    #[test]
    fn a_backdrop_on_one_side_only_is_not_a_difference_in_the_subject() {
        let dir = Dir::new("backdrop");
        let flat = RgbaImage::from_fn(20, 30, |x, y| if figure().get_pixel(x, y)[3] == 0 { Rgba([118, 189, 83, 255]) } else { *figure().get_pixel(x, y) });
        let (a, b) = (dir.put("a.png", png(&flat)), dir.put("b.png", png(&figure())));
        assert!(compare(&a, &b, &Options::default()).unwrap().same);
    }

    #[test]
    fn text_reports_the_largest_change_first() {
        let dir = Dir::new("text");
        let a = dir.put("a.txt", "one\ntwo\nthree\nfour\nfive\nsix\n");
        let b = dir.put("b.txt", "one\n2\nthree\nfour\n5\n6\n");
        let r = compare(&a, &b, &Options::default()).unwrap();
        assert!(r.text.contains("3 lines differ in 2 places") && r.text.contains("1. at reference line 5:\n   reference: five"), "{}", r.text);
        let c = dir.put("c.txt", "one\ntwo\nthree\nfour\nfive\nsix");
        assert!(compare(&a, &c, &Options::default()).unwrap().text.contains("Only spacing or line ends differ"));
    }

    #[test]
    fn data_is_compared_by_value() {
        let dir = Dir::new("data");
        let a = dir.put("a.json", r#"{"n": 1, "list": [1, 2, {"x": "y"}]}"#);
        let b = dir.put("b.json", "{\"list\": [1.0, 2,\n {\"x\": \"y\"}], \"n\": 1}");
        assert!(compare(&a, &b, &Options::default()).unwrap().same);
        let c = dir.put("c.json", r#"{"n": 1, "list": [1, 3, {"x": "y"}], "more": 1}"#);
        let r = compare(&a, &c, &Options::default()).unwrap();
        assert!(r.text.contains("$.list[1]: reference 2, result 3") && r.text.contains("$.more: reference (missing), result 1"), "{}", r.text);
        let (x, y) = (dir.put("x.csv", "id,name\n1,\"a, b\"\n2,c\n"), dir.put("y.csv", "id,name\n1,\"a, b\"\n2,d\n"));
        assert!(compare(&x, &y, &Options::default()).unwrap().text.contains("$[1].name: reference \"c\", result \"d\""));
    }

    fn wav(seconds: f32, hz: f32, volume: f32) -> Vec<u8> {
        let n = (seconds * 16_000.0) as u32;
        let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        out.extend(16_000u32.to_le_bytes());
        out.extend(32_000u32.to_le_bytes());
        out.extend(b"\x02\0\x10\0data");
        out.extend((n * 2).to_le_bytes());
        for i in 0..n {
            out.extend((((std::f32::consts::TAU * hz * i as f32 / 16_000.0).sin() * volume * 32_000.0) as i16).to_le_bytes());
        }
        out
    }

    #[test]
    fn sound_names_the_pitch_and_level_that_differ() {
        let dir = Dir::new("sound");
        let (a, b) = (dir.put("a.wav", wav(1.0, 440.0, 0.5)), dir.put("b.wav", wav(1.0, 1_500.0, 0.5)));
        let m = measure(&a, &Options::default()).unwrap().text;
        assert!(m.contains("1.00 s, 16000 Hz, mono") && (m.contains("near 438 Hz") || m.contains("near 445 Hz")), "{m}");
        let r = compare(&a, &b, &Options::default()).unwrap();
        assert!(r.likeness < 0.9 && r.text.contains("1000–2000 Hz") && r.text.contains("too loud"), "{}", r.text);
        assert!(compare(&a, &dir.put("c.wav", wav(1.0, 440.0, 0.5)), &Options::default()).unwrap().same);
        let quiet = compare(&a, &dir.put("d.wav", wav(1.0, 440.0, 0.4)), &Options::default()).unwrap();
        assert!(quiet.likeness > 0.9 && !quiet.same, "{}", quiet.text);
    }

    #[test]
    fn folders_and_different_kinds() {
        let dir = Dir::new("folders");
        dir.put("a/x.txt", "1\n");
        dir.put("a/sub/y.txt", "2\n");
        dir.put("b/x.txt", "1\n");
        dir.put("b/z.txt", "3\n");
        let r = compare(&dir.0.join("a"), &dir.0.join("b"), &Options::default()).unwrap();
        assert!(r.text.contains("sub/y.txt: missing from the result") && r.text.contains("z.txt: only in the result"), "{}", r.text);
        let p = dir.put("p.png", png(&figure()));
        assert!(compare(&dir.0.join("a/x.txt"), &p, &Options::default()).unwrap().text.contains("the reference is text, the result is a picture"));
        assert!(compare(&dir.0.join("nope"), &p, &Options::default()).is_err());
        let broken = dir.put("broken.wav", b"RIFF\0\0\0\0WAVEfmt \xff\xff\xff\xff........................................");
        assert!(measure(&broken, &Options::default()).is_err());
    }

    /// A figure with an outline: soft shading or flat areas.
    fn drawn(seed: u32, soft: bool, black: bool) -> RgbaImage {
        let (w, h) = (34 + seed % 3, 90 + seed % 5);
        RgbaImage::from_fn(50, 100, |x, y| {
            let (dx, dy) = ((x as f32 - 25.0) / (w as f32 / 2.0), (y as f32 - 50.0) / (h as f32 / 2.0));
            let d = dx * dx + dy * dy;
            if d > 1.0 {
                Rgba([0, 0, 0, 0])
            } else if d > 0.85 {
                if black { Rgba([0, 0, 0, 255]) } else { Rgba([110, 60, 50, 255]) }
            } else {
                let tone = if soft { ((x * 7 + y * 3 + seed) % 40) as u8 } else { 0 };
                Rgba([170 + tone, 110 + tone, 90 + tone / 2, 255])
            }
        })
    }

    #[test]
    fn an_original_is_told_where_it_falls_outside_the_real_ones() {
        let dir = Dir::new("set");
        for seed in 0..5 {
            dir.put(&format!("real/{seed}.png"), png(&drawn(seed, true, false)));
        }
        dir.put("real/notes.txt", "not a picture");
        let real = [dir.0.join("real")];
        let fits = compare_with_examples(&real, &dir.put("good.png", png(&drawn(7, true, false)))).unwrap();
        assert!(fits.fits && !fits.same && fits.picture.is_some(), "{}", fits.text);
        assert!(fits.text.contains("against 5 real examples"), "{}", fits.text);
        let off = compare_with_examples(&real, &dir.put("bad.png", png(&drawn(3, false, true)))).unwrap();
        assert!(!off.fits && off.likeness < fits.likeness, "{}", off.text);
        assert!(off.text.contains("outline") && off.text.contains("colors: yours 2"), "{}", off.text);
        let all = measure_examples(&real).unwrap();
        assert!(all.text.contains("What 5 real examples share") && all.picture.is_some(), "{}", all.text);
        // One built from another: the shared part is found where it moved to.
        let (mut a, mut b) = (drawn(1, true, false), drawn(4, true, false));
        for (x, y) in (0..14).flat_map(|x| (0..12).map(move |y| (x, y))) {
            let p = Rgba([(x * 17) as u8, (y * 20) as u8, ((x * y) % 7 * 30) as u8, 255]);
            a.put_pixel(18 + x, 30 + y, p);
            b.put_pixel(20 + x, 33 + y, p);
        }
        let built = measure_examples(&[dir.put("a.png", png(&a)), dir.put("b.png", png(&b))]).unwrap();
        assert!(built.text.contains("Used again pixel for pixel") && built.text.contains("a.png and b.png"), "{}", built.text);
        let (row, place) = blind_row(&real, &dir.0.join("bad.png"), 5).unwrap();
        assert!((1..=6).contains(&place) && row.picture.is_some() && row.text.starts_with("6 pictures"), "{place} {}", row.text);
        assert!((0..20).map(|s| blind_row(&real, &dir.0.join("bad.png"), s).unwrap().1).collect::<std::collections::HashSet<_>>().len() > 3);
        let copy = compare_with_examples(&real, &dir.put("copy.png", png(&drawn(2, true, false)))).unwrap();
        assert!(copy.text.contains("It is a copy of 2.png"), "{}", copy.text);
        // In other colors it is still that one.
        let mut other = drawn(2, true, false);
        other.pixels_mut().for_each(|p| *p = Rgba([p[2], p[0], p[1], p[3]]));
        let other = compare_with_examples(&real, &dir.put("other.png", png(&other))).unwrap();
        assert!(other.text.contains("of its shading is that of 2.png"), "{}", other.text);
        assert!(compare_with_examples(&real, &dir.put("a.txt", "Hello there.")).is_ok(), "the note is an example of text");
        assert!(compare_with_examples(&[dir.0.join("real/0.png")], &dir.put("b.txt", "Hello.")).is_err());
    }

    #[test]
    fn writing_is_held_to_the_examples_too() {
        let dir = Dir::new("set-text");
        let plain = |n: usize| (0..12).map(|i| format!("We fixed item {i} of {n} today. It works now.")).collect::<Vec<_>>().join("\n");
        let real: Vec<PathBuf> = (1..5).map(|n| dir.put(&format!("{n}.md"), plain(n))).collect();
        assert!(compare_with_examples(&real, &dir.put("mine.md", plain(9))).unwrap().fits);
        let florid = "Notwithstanding the considerable, multifaceted and unquestionably transformative undertaking which our organization has embarked upon, there nevertheless remain, as one might reasonably anticipate, innumerable opportunities for comprehensive enhancement!".repeat(6);
        let off = compare_with_examples(&real, &dir.put("florid.md", florid)).unwrap();
        assert!(!off.fits && off.text.contains("words in a sentence"), "{}", off.text);
    }

    #[test]
    fn two_looks_at_one_thing_say_what_a_person_would_see_change() {
        // A page: a dark box with a line of marks on a light ground.
        let page = |ink: [u8; 3], x0: u32, grain: u8| {
            png(&RgbaImage::from_fn(960, 600, |x, y| {
                let [r, g, b] = match (x, y) {
                    _ if (x0..x0 + 200).contains(&x) && (100..220).contains(&y) => if x / 5 % 2 == 0 { ink } else { [250, 250, 250] },
                    _ => [225, 228, 230],
                };
                let n = if grain > 0 { (x * 31 + y * 17) as u8 % grain } else { 0 };
                Rgba([r + n, g + n, b + n, 255])
            }))
        };
        let before = page([40, 60, 90], 300, 0);
        assert_eq!(change(&before, &before).unwrap().share, 0.0);
        assert_eq!(change(&before, &page([40, 60, 90], 300, 3)).unwrap().share, 0.0, "grain nobody sees");
        let tones = change(&before, &page([140, 30, 40], 300, 0)).unwrap();
        assert!(tones.tones && tones.area == [300, 96, 198, 126] && (0.03..0.06).contains(&tones.share), "{tones:?}");
        let moved = change(&before, &page([40, 60, 90], 322, 0)).unwrap();
        assert!(!moved.tones && moved.share > 0.0, "{moved:?}");
        // One pixel of a small drawing is seen; of a large one it is not.
        let mut dot = figure();
        dot.put_pixel(6, 10, Rgba([0, 0, 255, 255]));
        assert_eq!(change(&png(&figure()), &png(&dot)).unwrap().area, [6, 10, 1, 1]);
        assert_eq!(change(&png(&figure()), &before).unwrap().was, Some((20, 30)));
        assert!(change(b"no picture", &before).is_none());
    }

    #[test]
    fn a_glimpse_is_small_whatever_the_pictures_are() {
        let photo = |w: u32, h: u32| png(&RgbaImage::from_fn(w, h, |x, y| Rgba([(x / 5) as u8, (y / 4) as u8, ((x * y) / 900) as u8, 255])));
        let (_, kind, w, h) = glimpse(&[photo(1600, 900), photo(700, 1000), photo(1280, 720), photo(1280, 720)]).unwrap();
        assert_eq!(kind, "image/jpeg");
        assert!(w > h && w * h <= 400_000 && w < 900, "two by two: {w}×{h}");
        let (_, _, w, h) = glimpse(&[photo(1600, 900), photo(400, 900), photo(400, 900)]).unwrap();
        assert!(w * h <= 400_000 && h > 300, "tall ones in a row: {w}×{h}");
        let (bytes, kind, w, h) = glimpse(&[png(&figure()), png(&enlarge(&figure(), 9))]).unwrap();
        assert!(kind == "image/png" && w * h <= 400_000 && h > 250, "small ones enlarged: {w}×{h}");
        assert!(image::load_from_memory(&bytes).is_ok());
    }

    /// What a look costs: `cargo test --release -p meccha-compare cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn cost() {
        // A rendered scene as a browser saves it: light, shapes, grain.
        let scene = |seed: u32| {
            png(&RgbaImage::from_fn(1280, 800, |x, y| {
                let grain = ((x * 7919 + y * 104_729 + seed).wrapping_mul(2_654_435_761) >> 28) as u8;
                let wall = if (x / 40 + y / 50 + seed) % 3 == 0 { 70 } else { 10 };
                Rgba([(x / 9) as u8 + grain + wall, (y / 6) as u8 + grain, ((x + y) / 12) as u8 + wall, 255])
            }))
        };
        let (real, before, now) = ([scene(1), scene(2)], scene(3), scene(4));
        let start = std::time::Instant::now();
        let change = change(&before, &now).unwrap();
        println!("change: {:?}, {change:?}", start.elapsed());
        let start = std::time::Instant::now();
        let (bytes, _, w, h) = glimpse(&[real[0].clone(), real[1].clone(), before, now.clone()]).unwrap();
        println!("row: {:?}, {w}×{h}, {} tokens, {} bytes as sent; the picture itself {}", start.elapsed(), w * h / 750, bytes.len() * 4 / 3, now.len() * 4 / 3);
    }
}
