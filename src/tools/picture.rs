//! Pictures on their way to the model. The whole conversation goes to the
//! server with every request, each attached picture again, so one is made as
//! small as what it shows allows, once, when it is attached; from then on its
//! bytes stay the same and the server keeps what it has read. Drawings, pages
//! and screens of text keep every pixel; a photograph or a rendered scene
//! goes as a JPEG, as fine as the line to the server carries. Measured on a
//! home network: five photographs and renders, 3.3 MB, held up every step of
//! a session by half a minute. The file itself is never touched.

use crate::provider::Block;
use meccha_pixels::Picture;
use std::sync::Mutex;

/// Below this a smaller file is not worth the work.
const SMALL: usize = 8 * 1024;

/// Up to here a picture with hard edges (a page, a screen of text, a
/// drawing) is sent with every pixel.
const LARGE: usize = 160 * 1024;
/// A render or a photograph smaller than this is not worth the work.
const SMOOTH: usize = 32 * 1024;

/// Bytes a second to each model server, as large requests went out.
static LINES: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());
/// How long the first word took for so many bytes, per model server: what is
/// left without the reading, and the whole wait.
static WAITS: Mutex<Vec<(String, Vec<Wait>)>> = Mutex::new(Vec::new());
/// Bytes a second as those waits, or an earlier session, tell them.
static SLOW: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());
/// Requests looked at for that, and how far apart in size they must lie.
const LOOKED_AT: usize = 24;
const APART: f64 = 256.0 * 1024.0;

/// Characters of base64 text a picture has room for on the slowest and on
/// the fastest line.
const LEAST: usize = 96 * 1024;
const MOST: usize = 1536 * 1024;

#[derive(Clone, Copy)]
struct Wait {
    bytes: f64,
    left: f64,
    whole: f64,
}

/// A large request to `server` went out at this pace.
pub fn line(server: &str, rate: f64) {
    // Tests share one process: none may change what another is shown.
    if cfg!(test) {
        return;
    }
    let mut lines = LINES.lock().unwrap();
    match lines.iter_mut().find(|(s, _)| s == server) {
        Some((_, old)) => *old = (*old + rate) / 2.0,
        None => lines.push((server.to_string(), rate)),
    }
}

/// The first word of an answer took `whole` seconds after `bytes` had been
/// sent, `left` of them without what the server read meanwhile. Behind a relay
/// or a gateway on this machine an upload seems to be gone at once: how much
/// longer larger requests wait tells the pace of the whole way.
pub fn waited(server: &str, bytes: usize, left: f64, whole: f64) {
    if cfg!(test) {
        return;
    }
    let mut all = WAITS.lock().unwrap();
    let at = all.iter().position(|(s, _)| s == server).unwrap_or_else(|| {
        all.push((server.to_string(), Vec::new()));
        all.len() - 1
    });
    let waits = &mut all[at].1;
    if waits.len() == LOOKED_AT {
        waits.remove(0);
    }
    waits.push(Wait { bytes: bytes as f64, left, whole });
    let mut slow = SLOW.lock().unwrap();
    let known = slow.iter().find(|(s, _)| s == server).map(|(_, rate)| *rate);
    slow.retain(|(s, _)| s != server);
    slow.extend(pace_now(waits, known).map(|rate| (server.to_string(), rate)));
}

/// What these waits say of the pace, and what was `known` where they say
/// nothing. All of a request has arrived before its answer begins, so the way
/// carries at least that much in that time. A pace far below it came from
/// something else that takes longer in a longer conversation, such as the
/// server looking at a new picture: then nothing is known of the way.
fn pace_now(waits: &[Wait], known: Option<f64>) -> Option<f64> {
    let left: Vec<(f64, f64)> = waits.iter().map(|w| (w.bytes, w.left)).collect();
    let rate = pace_of(&left, known).unwrap_or(known)?;
    let carried = waits.iter().filter(|w| w.whole > 0.0).map(|w| w.bytes / w.whole).fold(0.0, f64::max);
    (rate * 2.0 >= carried).then_some(rate.max(carried))
}

/// The straight line through (bytes, seconds): its slope, where it starts,
/// what is left over in squares, and how far apart the bytes lie in squares.
fn line_through(waits: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let n = waits.len() as f64;
    let (x, y) = waits.iter().fold((0.0, 0.0), |sum, w| (sum.0 + w.0 / n, sum.1 + w.1 / n));
    let spread: f64 = waits.iter().map(|w| (w.0 - x).powi(2)).sum();
    let slope = waits.iter().map(|w| (w.0 - x) * (w.1 - y)).sum::<f64>() / spread;
    let off = waits.iter().map(|w| (w.1 - y - slope * (w.0 - x)).powi(2)).sum();
    (slope, y - slope * x, off, spread)
}

/// Bytes a second from (bytes, seconds): the slope of a line through them,
/// when it stands out clearly from how much the waits differ anyway; else
/// what was `known`, unless they speak against it. `None` while there is too
/// little to tell by.
fn pace_of(waits: &[(f64, f64)], known: Option<f64>) -> Option<Option<f64>> {
    let far_apart = |waits: &[(f64, f64)]| {
        let (least, most) = waits.iter().fold((f64::MAX, 0.0_f64), |(a, b), w| (a.min(w.0), b.max(w.0)));
        waits.len() >= 5 && most - least >= APART
    };
    let mut waits = waits.to_vec();
    if !far_apart(&waits) {
        return None;
    }
    // A wait is now and then much longer for reasons of the server's own, and
    // never much shorter: the worst in eight have no say.
    for _ in 0..waits.len() / 8 {
        let (slope, at, ..) = line_through(&waits);
        let over = |w: &(f64, f64)| w.1 - at - slope * w.0;
        let worst = (0..waits.len()).max_by(|a, b| over(&waits[*a]).total_cmp(&over(&waits[*b])))?;
        waits.remove(worst);
    }
    if !far_apart(&waits) {
        return None;
    }
    let (slope, _, off, spread) = line_through(&waits);
    let n = waits.len() as f64;
    let doubt = 3.0 * (off / (n - 2.0) / spread).sqrt();
    Some(if slope > doubt { Some(1.0 / slope) } else { known.filter(|rate| 1.0 / rate <= slope + doubt) })
}

/// The pace an earlier session saw, until this one has its own.
pub fn line_was(server: &str, rate: f64) {
    let mut slow = SLOW.lock().unwrap();
    if !cfg!(test) && !slow.iter().any(|(s, _)| s == server) {
        slow.push((server.to_string(), rate));
    }
}

/// Bytes a second to `server`, once large requests have shown it.
pub fn pace(server: &str) -> Option<f64> {
    slowest(|s| s == server)
}

fn slowest(of: impl Fn(&str) -> bool) -> Option<f64> {
    [&LINES, &SLOW].iter().flat_map(|seen| seen.lock().unwrap().clone()).filter(|(s, _)| of(s)).map(|(_, rate)| rate).reduce(f64::min)
}

/// Characters of base64 text one picture has room for now. It may be sent to
/// any of the servers in use, so the slowest counts.
pub fn room() -> usize {
    room_on(slowest(|_| true))
}

/// With half a dozen pictures in the talk a request is on its way for a
/// second or two.
pub fn room_on(rate: Option<f64>) -> usize {
    rate.map_or(STAYS, |rate| ((rate / 4.0) as usize).clamp(LEAST, MOST))
}

/// A picture file, its pixels read when somebody first asks and never twice.
struct File<'a> {
    bytes: &'a [u8],
    media_type: &'a str,
    seen: std::cell::OnceCell<Option<Picture>>,
    still: std::cell::OnceCell<bool>,
}

impl<'a> File<'a> {
    fn new(bytes: &'a [u8], media_type: &'a str) -> Self {
        Self { bytes, media_type, seen: Default::default(), still: Default::default() }
    }

    fn seen(&self) -> Option<&Picture> {
        self.seen.get_or_init(|| Picture::read(self.bytes)).as_ref()
    }

    /// One picture of a kind that can be made anew.
    fn still(&self) -> bool {
        *self.still.get_or_init(|| matches!(self.media_type, "image/png" | "image/jpeg" | "image/webp") && !moves(self.bytes, self.media_type))
    }

    fn as_it_is(&self) -> Sent {
        let (width, height) = super::fs_tools::image_info(self.bytes).map_or((0, 0), |(_, w, h)| (w, h));
        Sent { media_type: self.media_type.to_string(), data: super::fs_tools::base64(self.bytes), width, height }
    }
}

/// What goes to the model of a picture, but for where it came from.
#[derive(Clone)]
struct Sent {
    media_type: String,
    data: String,
    width: u32,
    height: u32,
}

impl Sent {
    fn jpeg(bytes: &[u8], (width, height): (u32, u32)) -> Self {
        Self { media_type: "image/jpeg".into(), data: super::fs_tools::base64(bytes), width, height }
    }

    fn png(bytes: &[u8], (width, height): (u32, u32)) -> Self {
        Self { media_type: "image/png".into(), data: super::fs_tools::base64(bytes), width, height }
    }

    fn block(self, source: String) -> Block {
        Block::Image { media_type: self.media_type, data: self.data, source, width: self.width, height: self.height }
    }
}

/// What was made of pictures, by what they hold: the same picture looked at
/// again, or made smaller again, is not made again. The oldest go first.
#[derive(Default)]
struct Made {
    all: std::collections::VecDeque<(u64, usize, Sent)>,
    bytes: usize,
}

static MADE: Mutex<Made> = Mutex::new(Made { all: std::collections::VecDeque::new(), bytes: 0 });
const MADE_BYTES: usize = 24 * 1024 * 1024;

fn key_of(parts: impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher as _, RandomState};
    // Another one in each session: no two pictures from the web can be made
    // to pass for each other.
    static SEED: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
    SEED.get_or_init(RandomState::new).hash_one(parts)
}

/// What was made under `key` in `room`, or is made now. Made with more room
/// it is as good as long as it fits.
fn once(key: u64, room: usize, make: impl FnOnce() -> Sent) -> Sent {
    if let Some((.., sent)) = MADE.lock().unwrap().all.iter().rev().find(|(k, r, sent)| *k == key && (*r == room || *r > room && sent.data.len() <= room)) {
        return sent.clone();
    }
    let sent = make();
    let mut made = MADE.lock().unwrap();
    made.bytes += sent.data.len();
    made.all.push_back((key, room, sent.clone()));
    while made.bytes > MADE_BYTES {
        let Some((.., old)) = made.all.pop_front() else { break };
        made.bytes -= old.data.len();
    }
    sent
}

/// The block for a picture file, in its full size.
pub fn block(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> Block {
    sized(&File::new(bytes, media_type), (width, height), room()).block(source)
}

fn sized(file: &File, size: (u32, u32), room: usize) -> Sent {
    once(key_of(("full", file.media_type, size, file.bytes)), room, || full(file, size, room))
}

/// The finest JPEG that has room, where one says as much as a file of `now`
/// bytes and is clearly smaller; for a page or a screen never coarse. `None`
/// too where something would be lost that matters: see-through parts, more
/// than one picture.
fn fine_jpeg(seen: &Picture, now: usize, room: usize) -> Option<std::sync::Arc<Vec<u8>>> {
    let edges = seen.hard_edges();
    if now <= if edges { LARGE } else { SMOOTH } || seen.see_through() {
        return None;
    }
    let qualities = if edges { &[90, 85][..] } else { &[90, 80, 70][..] };
    // What was a JPEG already gains nothing from a finer one.
    let gains = |out: &[u8]| out.len() * 10 < now * 8;
    let good = |out: &Option<std::sync::Arc<Vec<u8>>>| out.as_ref().is_none_or(|out| out.len() * 4 / 3 <= room && gains(out));
    meccha_pixels::until(qualities.len(), |at| seen.jpeg(qualities[at]), good).pop().flatten().filter(|out| gains(out))
}

/// The best PNG can take seconds, and for most large pictures it is thrown
/// away: it is given up as soon as it is larger than what the JPEG has won
/// against anyway.
fn png_or_jpeg(seen: &Picture, now: usize, room: usize, png: impl FnOnce(usize) -> Option<Vec<u8>>) -> (Option<Vec<u8>>, Option<std::sync::Arc<Vec<u8>>>) {
    let fine = fine_jpeg(seen, now, room);
    let edges = seen.hard_edges();
    if !edges && now > 2 * LARGE && fine.as_ref().is_some_and(|fine| fine.len() * 3 <= now) {
        return (None, fine);
    }
    let most = fine.as_ref().map_or(usize::MAX, |fine| (fine.len() * 10 / 8).max(if edges { LARGE } else { SMOOTH }));
    match png(most) {
        Some(png) => {
            let fine = fine_jpeg(seen, png.len(), room);
            (Some(png), fine)
        }
        None => (None, fine),
    }
}

fn full(file: &File, size: (u32, u32), room: usize) -> Sent {
    let now = file.bytes.len();
    let as_it_is = || Sent { width: size.0, height: size.1, ..file.as_it_is() };
    let png = file.media_type == "image/png" && now > SMALL;
    if !file.still() || !png && now <= SMOOTH {
        return as_it_is();
    }
    let Some(seen) = file.seen() else { return as_it_is() };
    let (smaller, fine) = if png {
        png_or_jpeg(seen, now, room, |most| smaller_than(file, most))
    } else {
        (None, fine_jpeg(seen, now, room))
    };
    match (fine, smaller) {
        (Some(fine), _) => Sent::jpeg(&fine, seen.size()),
        (None, Some(png)) => Sent::png(&png, seen.size()),
        (None, None) => as_it_is(),
    }
}

/// Pixels somebody just made or cut out, in the way a file with them goes;
/// `None` where they are too many for any.
pub fn pixels(pixels: image::DynamicImage, source: String, whole: bool) -> Option<Block> {
    let size = (pixels.width(), pixels.height());
    let most = super::fs_tools::MAX_IMAGE_BYTES;
    let mut quick = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut quick, image::ImageFormat::Png).ok()?;
    let (mut bytes, mut media_type) = (quick.into_inner(), "image/png");
    let mut seen = std::cell::OnceCell::from(Some(Picture::of(pixels)));
    if bytes.len() > most {
        // From here on this is the picture, and what is said of it.
        bytes = seen.take()??.jpeg(75)?.to_vec();
        media_type = "image/jpeg";
    }
    let file = File { bytes: &bytes, media_type, seen, still: Default::default() };
    let made = if whole { whole_in(&file, size, room()) } else { sized(&file, size, room()) };
    (bytes.len() <= most).then(|| made.block(source))
}

/// A picture file looked at as a whole: a photograph or a render that is too
/// heavy for the line in its full size is shown smaller. What needs a closer
/// look is cropped from the file.
pub fn whole(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> Block {
    whole_in(&File::new(bytes, media_type), (width, height), room()).block(source)
}

fn whole_in(file: &File, size: (u32, u32), room: usize) -> Sent {
    once(key_of(("whole", file.media_type, size, file.bytes)), room, || {
        let small = (1..=SPRITE).contains(&size.0.max(size.1)) && file.still();
        small.then(|| file.seen().and_then(enlarged)).flatten().unwrap_or_else(|| lighter(file, size, room))
    })
}

/// The block for what a screen or a page shows, whose points one may click:
/// only a photograph or a rendered scene too heavy for the line is smaller,
/// and then the result says by how much.
pub fn shot(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> (Block, String) {
    shot_in(bytes, media_type, source, (width, height), room())
}

fn shot_in(bytes: &[u8], media_type: &str, source: String, (width, height): (u32, u32), room: usize) -> (Block, String) {
    let sent = once(key_of(("lighter", media_type, (width, height), bytes)), room, || lighter(&File::new(bytes, media_type), (width, height), room));
    let (w, h) = (sent.width, sent.height);
    let note = if w > 0 && w != width {
        format!(" (Shown at {w}x{h}, the file has {width}x{height}: a point seen here times {:.2} is the point there.)", f64::from(width) / f64::from(w))
    } else {
        String::new()
    };
    (sent.block(source), note)
}

fn lighter(file: &File, size: (u32, u32), room: usize) -> Sent {
    let full = full(file, size, room);
    if full.data.len() <= room || !file.still() {
        return full;
    }
    let Some(seen) = file.seen().filter(|seen| !seen.hard_edges() && !seen.see_through()) else { return full };
    let given = file.bytes.len().div_ceil(3) * 4;
    let smaller = if given <= room { Some(Sent { width: size.0, height: size.1, ..file.as_it_is() }) } else { shrunk(seen, given, room, 1.0) };
    smaller.filter(|smaller| smaller.data.len() < full.data.len()).unwrap_or(full)
}

/// Characters of base64 text one picture may take that goes along with every
/// request to the end, and all of an opening message together. Measured: a
/// sheet of 26 photographs took 2.2 million as PNG and held up every reply
/// by over ten seconds; in 330 thousand it shows the same.
pub const STAYS: usize = 336 * 1024;
pub const OPENING: usize = 1024 * 1024;

/// The picture in at most about `most` characters: a coarser JPEG first,
/// then a smaller one. The file it was made from is still there to look at
/// closely. What cannot be read or is small enough stays as it is.
pub fn within(picture: Block, most: usize) -> Block {
    smaller(picture, most, usize::MAX)
}

/// The same, and it costs the model at most about so many tokens.
pub fn smaller(picture: Block, most: usize, cost: usize) -> Block {
    let Block::Image { data, source, width, height, media_type } = &picture else { return picture };
    let now = tokens(*width, *height);
    if data.len() <= most && now <= cost {
        return picture;
    }
    let less = if now > cost { (cost as f32 / now as f32).sqrt() } else { 1.0 };
    let made = once(key_of(("smaller", most, cost, data)), most, || {
        let made = decoded(data).and_then(|bytes| Picture::read(&bytes)).and_then(|seen| shrunk(&seen, data.len(), most, less));
        made.unwrap_or_else(|| Sent { media_type: media_type.clone(), data: data.clone(), width: *width, height: *height })
    });
    made.block(source.clone())
}

/// Several at once, each on a core of its own.
pub fn smaller_all(pictures: Vec<Block>, most: usize, cost: usize) -> Vec<Block> {
    let pictures: Vec<Mutex<Option<Block>>> = pictures.into_iter().map(|p| Mutex::new(Some(p))).collect();
    let made = meccha_pixels::at_once(pictures.len(), |at| pictures[at].lock().unwrap().take().map(|p| smaller(p, most, cost)));
    made.into_iter().flatten().collect()
}

/// `seen`, whose file takes `now` characters, in at most about `most`.
/// `None` where that gains nothing.
fn shrunk(seen: &Picture, now: usize, most: usize, less: f32) -> Option<Sent> {
    let flat = seen.flat();
    // Fine writing keeps its size longest, a photograph its smoothness.
    let steps = if seen.hard_edges() { [(80, 1.0), (70, 1.0), (60, 1.0), (70, 0.75), (70, 0.55), (60, 0.4), (60, 0.25)] } else { [(80, 1.0), (70, 1.0), (75, 0.75), (75, 0.6), (70, 0.5), (60, 0.4), (60, 0.25)] };
    let made = meccha_pixels::until(
        steps.len(),
        |at| {
            let (quality, scale) = (steps[at].0, steps[at].1 * less);
            let (w, h) = (((flat.width() as f32 * scale) as u32).max(1), ((flat.height() as f32 * scale) as u32).max(1));
            let out = if scale < 1.0 { meccha_pixels::jpeg(&meccha_pixels::scaled(&flat, w, h), quality) } else { meccha_pixels::jpeg(&flat, quality) };
            Some(Sent::jpeg(&out?, (w, h)))
        },
        |made| made.as_ref().is_none_or(|made| made.data.len() <= most),
    );
    let mut best: Option<Sent> = None;
    for made in made {
        let made = made?;
        if made.data.len() < best.as_ref().map_or(if less < 1.0 { usize::MAX } else { now }, |b| b.data.len()) {
            best = Some(made);
        }
    }
    best
}

/// The pictures of a message that stays to the end, in the room there is for
/// all of them. None is left out.
pub fn fit(content: &mut [Block]) {
    let sizes: Vec<usize> = content.iter().filter_map(|b| match b { Block::Image { data, .. } => Some(data.len()), _ => None }).collect();
    if sizes.iter().sum::<usize>() <= OPENING {
        return;
    }
    for block in content.iter_mut().filter(|b| matches!(b, Block::Image { .. })) {
        let whole = std::mem::replace(block, Block::Text { text: String::new() });
        *block = within(whole, OPENING / sizes.len());
    }
}

/// The file behind a picture's base64 text.
pub fn decoded(data: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// What a picture's base64 text holds, from its header: type, width, height.
pub fn info(data: &str) -> Option<(&'static str, u32, u32)> {
    let head = data.len().min(64 * 1024) / 4 * 4;
    super::fs_tools::image_info(&decoded(data.get(..head)?)?)
}

/// What a picture costs in the prompt: its size in pixels, whatever the
/// length of its base64 text.
pub fn tokens(width: u32, height: u32) -> usize {
    ((width as usize * height as usize) / 750).clamp(100, 8_000)
}

/// Up to here a picture is a sprite or an icon.
const SPRITE: u32 = 256;

/// A sprite or an icon with every pixel drawn as a square of them. A model
/// sees a picture in patches of some 30 pixels: of a figure 32 wide it would
/// see one patch.
fn enlarged(seen: &Picture) -> Option<Sent> {
    let (width, height) = seen.size();
    let longest = width.max(height);
    if longest == 0 || longest > SPRITE {
        return None;
    }
    let times = (768 / longest).min(16);
    let (width, height) = (width * times, height * times);
    let larger = Picture::of(seen.pixels().resize_exact(width, height, image::imageops::FilterType::Nearest));
    Some(Sent::png(&larger.png(usize::MAX)?, (width, height)))
}

pub use meccha_pixels::upright;

/// More than one picture in the file.
fn moves(bytes: &[u8], media_type: &str) -> bool {
    match media_type {
        "image/png" => png::Decoder::new(std::io::Cursor::new(bytes)).read_info().map_or(true, |r| r.info().animation_control.is_some()),
        "image/webp" => bytes[..bytes.len().min(64 * 1024)].windows(4).any(|w| w == b"ANIM"),
        _ => false,
    }
}

/// The same pixels as a PNG at least a tenth smaller and of at most `most`
/// bytes. `None` too for a file that holds more than one still picture with
/// 8 bits a channel.
fn smaller_than(file: &File, most: usize) -> Option<Vec<u8>> {
    if meccha_pixels::png_holds_more(file.bytes)? {
        return None;
    }
    file.seen()?.png(most.min(file.bytes.len() * 9 / 10)).filter(|out| out.len() * 10 < file.bytes.len() * 9)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smaller_png(bytes: &[u8]) -> Option<Vec<u8>> {
        smaller_than(&File::new(bytes, "image/png"), usize::MAX)
    }

    fn plain_png(pixels: &image::RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, pixels.width(), pixels.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fastest);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn a_smaller_picture_has_the_same_pixels() {
        // Two, four, sixteen and 200 colours, some see-through; a grey ramp;
        // and more colours than a palette holds. Odd widths, so rows end
        // inside a byte.
        let shade = |n: u32| move |x: u32, y: u32| image::Rgba([((x * 7 + y) % n) as u8, 40, (n - 1) as u8, if n > 4 && x % n == 1 { 90 } else { 255 }]);
        let pictures = [2, 4, 16, 200]
            .map(|n| image::RgbaImage::from_fn(131, 97, shade(n)))
            .into_iter()
            .chain([
                image::RgbaImage::from_fn(131, 97, |x, y| image::Rgba([(x * y) as u8, (x * y) as u8, (x * y) as u8, 255])),
                image::RgbaImage::from_fn(131, 97, |x, y| image::Rgba([x as u8, y as u8, (x + y) as u8, 255])),
                image::RgbaImage::from_fn(131, 97, |x, y| image::Rgba([x as u8, y as u8, 9, (x / 2) as u8])),
            ]);
        for (i, pixels) in pictures.enumerate() {
            let before = plain_png(&pixels);
            let after = smaller_png(&before).unwrap_or_else(|| panic!("picture {i} did not get smaller"));
            let shown = image::load_from_memory(&after).unwrap().into_rgba8();
            assert!(shown == pixels, "picture {i} changed");
            assert!(smaller_png(&after).is_none(), "picture {i} is as small as it gets");
        }
    }

    #[test]
    fn a_large_rendered_picture_is_sent_as_a_fine_jpeg_and_a_see_through_one_is_not() {
        // Smooth light with grain, as in a photograph or a rendered scene.
        let scene = |alpha: u8| image::RgbaImage::from_fn(960, 540, |x, y| {
            let light = 90.0 + 70.0 * (x as f32 / 90.0).sin() * (y as f32 / 70.0).cos();
            let grain = |c: u32| (((x + 960 * y) * 3 + c).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(1_103_515_245) >> 30) as f32;
            image::Rgba([(light + grain(0)) as u8, (light * 0.8 + grain(1)) as u8, (200.0 - light + grain(2)) as u8, if x == 3 { alpha } else { 255 }])
        });
        let solid = plain_png(&scene(255));
        let Block::Image { data, media_type, width, .. } = block(&solid, "image/png", "a.png".into(), 960, 540) else { panic!() };
        assert_eq!((media_type.as_str(), width), ("image/jpeg", 960));
        let sent = decoded(&data).unwrap();
        assert!(sent.len() * 2 < smaller_png(&solid).map_or(solid.len(), |s| s.len()), "{}", sent.len());
        let seen = image::load_from_memory(&sent).unwrap().into_rgb8();
        let off: u64 = seen.pixels().zip(scene(255).pixels()).map(|(a, b)| (0..3).map(|i| u64::from(a[i].abs_diff(b[i]))).sum::<u64>()).sum();
        assert!(off / (960 * 540 * 3) < 3, "looks the same: {off}");
        let Block::Image { media_type, .. } = block(&plain_png(&scene(90)), "image/png", "b.png".into(), 960, 540) else { panic!() };
        assert_eq!(media_type, "image/png");
    }

    /// A photograph: light, shape and grain, no two points alike.
    fn photograph(width: u32, height: u32) -> image::RgbImage {
        image::RgbImage::from_fn(width, height, |x, y| {
            let light = 110.0 + 60.0 * (x as f32 / 37.0).sin() * (y as f32 / 23.0).cos() + 25.0 * ((x * y) as f32 / 900.0).sin();
            let mut n = (x + width * y).wrapping_mul(0x85eb_ca6b);
            n = (n ^ (n >> 13)).wrapping_mul(0xc2b2_ae35);
            let grain = |shift: u32| ((n >> shift) % 25) as f32;
            image::Rgb([(light + grain(3)) as u8, (light * 0.8 + grain(9)) as u8, (190.0 - light * 0.6 + grain(16)) as u8])
        })
    }

    fn jpeg(pixels: &image::RgbImage, quality: u8) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(pixels).unwrap();
        out
    }

    fn sent(block: &Block) -> (String, usize, u32, u32) {
        let Block::Image { data, media_type, width, height, .. } = block else { panic!("a picture") };
        let shown = image::load_from_memory(&decoded(data).unwrap()).unwrap();
        assert_eq!((shown.width(), shown.height()), (*width, *height), "it says the size it has");
        (media_type.clone(), data.len(), *width, *height)
    }

    #[test]
    fn a_photograph_follows_the_line_and_a_page_keeps_its_pixels() {
        let photo = jpeg(&photograph(800, 600), 92);
        let whole = |room| sent(&whole_in(&File::new(&photo, "image/jpeg"), (800, 600), room).block("p.jpg".into()));
        let (_, fast, w, _) = whole(MOST);
        assert_eq!(w, 800, "a fast line shows it in full");
        for room in [LEAST, 130_000] {
            let (kind, len, w, h) = whole(room);
            assert!(kind == "image/jpeg" && len <= room && len < fast && w < 800 && w >= 200, "{room}: {len} at {w}x{h}");
            assert!((w as f32 / h as f32 - 4.0 / 3.0).abs() < 0.01);
            assert_eq!(whole(room), (kind, len, w, h), "the same every time");
        }
        // Where coordinates are given in the picture it is never scaled.
        assert_eq!(sent(&sized(&File::new(&photo, "image/jpeg"), (800, 600), LEAST).block("p.jpg".into())).2, 800);
        // One whose points may be clicked says how to get from one to the other.
        let (block, note) = shot_in(&photo, "image/jpeg", "p.jpg".into(), (800, 600), LEAST);
        let (_, len, w, _) = sent(&block);
        assert!(len <= LEAST && w < 800 && note.contains(&format!("times {:.2}", 800.0 / f64::from(w))), "{len} {w} {note}");
        assert_eq!(shot_in(&photo, "image/jpeg", "p.jpg".into(), (800, 600), MOST).1, "");
        // A page: lines of small marks on an even ground.
        let page = image::RgbaImage::from_fn(700, 500, |x, y| {
            let mark = y % 20 < 9 && (x / 2 * 7 + y / 20 * 13) % 11 < 3;
            image::Rgba(if mark { [20, 20, (x % 200) as u8, 255] } else { [250, (y / 20) as u8, 250, 255] })
        });
        let png = plain_png(&page);
        let shown = whole_in(&File::new(&png, "image/png"), (700, 500), LEAST).block("page.png".into());
        let Block::Image { data, media_type, .. } = &shown else { panic!() };
        assert!(media_type == "image/png" && image::load_from_memory(&decoded(data).unwrap()).unwrap().into_rgba8() == page, "every pixel, also on a slow line");
    }

    #[test]
    fn what_was_made_of_a_picture_is_not_made_again() {
        let made = std::cell::Cell::new(0);
        let get = |key: u64, room: usize| once(key, room, || {
            made.set(made.get() + 1);
            Sent { media_type: "image/png".into(), data: "x".repeat(1_000), width: 1, height: 1 }
        }).data.len();
        let key = key_of("a picture of this test alone");
        assert_eq!((get(key, 5_000), get(key, 5_000), made.get()), (1_000, 1_000, 1));
        // It still fits where there is less room; more room may show more.
        assert_eq!((get(key, 2_000), made.get()), (1_000, 1));
        assert_eq!((get(key, 9_000), made.get()), (1_000, 2));
        assert_eq!((get(key, 500), made.get()), (1_000, 3));
        assert_eq!((get(key_of("another"), 5_000), made.get()), (1_000, 4));
    }

    #[test]
    fn a_part_cut_out_goes_as_its_file_would() {
        let photo = photograph(800, 600);
        let page = image::RgbaImage::from_fn(700, 500, |x, y| image::Rgba(if y % 20 < 9 && (x / 4) % 5 < 2 { [20, 20, 20, 255] } else { [250, 250, 240, 255] }));
        for (part, kind) in [(image::DynamicImage::ImageRgb8(photo), "image/jpeg"), (image::DynamicImage::ImageRgba8(page), "image/png")] {
            let (w, h) = (part.width(), part.height());
            let cut = sent(&pixels(part.clone(), "a.png".into(), false).unwrap());
            assert_eq!((cut.0.as_str(), cut.2, cut.3), (kind, w, h));
            let file = sent(&block(&plain_png(&part.to_rgba8()), "image/png", "a.png".into(), w, h));
            assert_eq!(cut, file);
        }
    }

    #[test]
    fn a_photograph_too_large_for_a_png_takes_no_more_room_than_ever() {
        let mut grain = 1_u32;
        let mut photo = image::RgbImage::new(1_600, 1_000);
        for (at, value) in photo.iter_mut().enumerate() {
            grain = grain.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *value = (grain >> 25) as u8 + (at / 40_000) as u8;
        }
        let sent = sent(&pixels(image::DynamicImage::ImageRgb8(photo.clone()), "p.jpg".into(), false).unwrap());
        assert_eq!((sent.0.as_str(), sent.1), ("image/jpeg", jpeg(&photo, 75).len().div_ceil(3) * 4));
    }

    #[test]
    fn several_made_smaller_at_once_come_back_in_order() {
        let photos: Vec<Block> = [700, 640, 500, 420].map(|w| block(&jpeg(&photograph(w, 400), 95), "image/jpeg", w.to_string(), w, 400)).into();
        let one_by_one: Vec<_> = photos.iter().map(|p| sent(&smaller(p.clone(), 30_000, usize::MAX))).collect();
        let at_once = smaller_all(photos, 30_000, usize::MAX);
        assert!(at_once.iter().zip(["700", "640", "500", "420"]).all(|(b, name)| matches!(b, Block::Image { source, .. } if source == name)));
        assert_eq!(at_once.iter().map(sent).collect::<Vec<_>>(), one_by_one);
    }

    #[test]
    fn a_sprite_is_shown_enlarged_with_the_same_pixels() {
        let sprite = image::RgbaImage::from_fn(32, 92, |x, y| image::Rgba([(x * 8) as u8, (y * 2) as u8, 90, if x < 4 { 0 } else { 255 }]));
        let shown = whole_in(&File::new(&plain_png(&sprite), "image/png"), (32, 92), STAYS).block("s.png".into());
        let Block::Image { data, width, height, .. } = &shown else { panic!() };
        assert_eq!((*width, *height), (256, 736));
        let seen = image::load_from_memory(&decoded(data).unwrap()).unwrap().into_rgba8();
        assert!(seen.enumerate_pixels().all(|(x, y, p)| p == sprite.get_pixel(x / 8, y / 8)));
        // Where coordinates are given in the picture it keeps its size.
        assert_eq!(sent(&sized(&File::new(&plain_png(&sprite), "image/png"), (32, 92), STAYS).block("s.png".into())).2, 32);
    }

    #[test]
    fn a_render_with_few_colours_is_not_kept_as_a_heavy_png() {
        // Soft light in 60 shades: a palette holds it, badly.
        let photo = photograph(800, 600);
        let render = image::RgbaImage::from_fn(800, 600, |x, y| { let v = photo.get_pixel(x, y)[0] / 4 * 4; image::Rgba([v, v, v / 2, 255]) });
        let png = plain_png(&render);
        let (kind, len, ..) = sent(&sized(&File::new(&png, "image/png"), (800, 600), STAYS).block("r.png".into()));
        assert!(kind == "image/jpeg" && len * 3 / 4 < smaller_png(&png).unwrap().len(), "{kind} {len}");
    }

    #[test]
    fn a_photograph_taken_sideways_arrives_upright() {
        let plain = jpeg(&photograph(900, 600), 95);
        // The camera's note: turn by a quarter.
        let mut turned = plain[..2].to_vec();
        let exif: [u8; 32] = *b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        turned.extend([0xff, 0xe1, 0, 34]);
        turned.extend(exif);
        turned.extend(&plain[2..]);
        let (_, _, w, h) = sent(&whole_in(&File::new(&turned, "image/jpeg"), (900, 600), 200_000).block("t.jpg".into()));
        assert!(h > w, "{w}x{h}");
    }

    #[test]
    fn a_drawing_that_is_to_be_turned_says_the_size_it_is_sent_in() {
        use image::ImageEncoder as _;
        let drawn = image::RgbImage::from_fn(900, 600, |x, y| image::Rgb([(x / 9 * 7) as u8, (y / 6 * 5) as u8, 9]));
        let mut turned = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new_with_quality(&mut turned, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::NoFilter);
        encoder.set_exif_metadata(b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0".to_vec()).unwrap();
        encoder.write_image(&drawn, 900, 600, image::ExtendedColorType::Rgb8).unwrap();
        let file = File::new(&turned, "image/png");
        assert!(smaller_than(&file, usize::MAX).is_some(), "it is made anew");
        let Block::Image { data, width, height, .. } = sized(&file, (900, 600), STAYS).block("t.png".into()) else { panic!() };
        let shown = image::load_from_memory(&decoded(&data).unwrap()).unwrap();
        assert_eq!((width, height, shown.width(), shown.height()), (600, 900, 600, 900));
    }

    #[test]
    fn a_slow_way_shows_in_the_waits() {
        let kb = 1024.0;
        // Waits of a real session over a line of some 60 KB/s, behind a relay.
        let slow = [(170.0, 1.1), (186.0, 1.3), (198.0, 1.9), (201.0, 1.2), (521.0, 3.4), (524.0, 3.2), (1055.0, 11.5), (1058.0, 17.5), (1235.0, 16.1)].map(|(b, s)| (b * kb, s));
        let pace = pace_of(&slow, None).flatten().unwrap();
        assert!((50e3..160e3).contains(&pace), "{pace}");
        assert_eq!(pace_of(&slow[..4], None), None, "too few, too much alike");
        // As recorded: one request of 258 KB waited 25 seconds.
        let spike = [(57.0, 1.1), (60.0, 1.5), (258.0, 24.8), (755.0, 4.3), (1005.0, 6.2), (1256.0, 5.5), (1507.0, 6.6), (1761.0, 8.2), (2017.0, 9.4), (2276.0, 12.0)].map(|(b, s)| (b * kb, s));
        assert!((180e3..260e3).contains(&pace_of(&spike, None).flatten().unwrap()));
        let fast = [(170.0, 1.9), (420.0, 1.1), (640.0, 2.4), (900.0, 1.2), (1100.0, 2.0), (1500.0, 1.4)].map(|(b, s)| (b * kb, s));
        assert_eq!(pace_of(&fast, None), Some(None), "waits that differ without a reason");
        assert_eq!(pace_of(&fast, Some(900e3)), Some(Some(900e3)), "nothing speaks against what was known");
        assert_eq!(pace_of(&fast, Some(60e3)), Some(None), "it is faster than it was");
    }

    #[test]
    fn a_way_that_carried_more_is_not_slow() {
        // New pictures: the server looks at each for two seconds. In between
        // the same history, all pictures in it, is answered at once.
        let mut waits = Vec::new();
        for step in 0..12 {
            let bytes = 400e3 + 90e3 * step as f64;
            waits.push(Wait { bytes, left: 0.3 + 0.35 * step as f64, whole: 1.2 + 0.35 * step as f64 });
            waits.push(Wait { bytes: bytes + 2e3, left: 0.1, whole: 0.2 });
        }
        let pictures: Vec<Wait> = waits.iter().copied().filter(|w| w.whole > 1.0).collect();
        assert!(pace_now(&pictures, None).is_some_and(|rate| rate < 600e3), "the pictures alone look like a slow way");
        assert_eq!(pace_now(&waits, None), None);
        assert_eq!(pace_now(&waits[..2], Some(267e3)), None, "what an earlier session thought goes with the first proof");
        // A way that is slow stays so, and no slower than it has shown.
        let slow: Vec<Wait> = [170e3, 400e3, 800e3, 1200e3, 1600e3, 2000e3].iter().map(|b| Wait { bytes: *b, left: b / 200e3 + 0.2, whole: b / 200e3 + 0.4 }).collect();
        assert!(pace_now(&slow, None).is_some_and(|rate| (190e3..210e3).contains(&rate)));
        assert_eq!(pace_now(&slow[..2], Some(150e3)).map(|rate| rate > 160e3), Some(true));
    }

    #[test]
    fn the_room_follows_the_measured_line() {
        for (rate, wanted) in [(None, STAYS), (Some(50_000.0), LEAST), (Some(1_000_000.0), 250_000), (Some(90_000_000.0), MOST)] {
            assert_eq!(room_on(rate), wanted);
        }
    }

    #[test]
    fn what_stays_to_the_end_is_made_smaller_and_never_left_out() {
        // Noise no compression finds a pattern in.
        let noisy = |seed: u32| image::RgbaImage::from_fn(900, 700, |x, y| {
            let mut n = (x + 900 * y).wrapping_add(seed.wrapping_mul(1_000_003));
            n = (n ^ (n >> 16)).wrapping_mul(0x85eb_ca6b);
            n = (n ^ (n >> 13)).wrapping_mul(0xc2b2_ae35);
            n ^= n >> 16;
            image::Rgba([(n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, if x < 9 { 0 } else { 255 }])
        });
        let one = |seed: u32| block(&plain_png(&noisy(seed)), "image/png", format!("{seed}.png"), 900, 700);
        let mut content = vec![Block::Text { text: "mine".into() }, one(1), one(2), one(3)];
        let sizes = |content: &[Block]| content.iter().filter_map(|b| match b { Block::Image { data, .. } => Some(data.len()), _ => None }).collect::<Vec<_>>();
        assert!(sizes(&content).iter().sum::<usize>() > OPENING);
        fit(&mut content);
        let after = sizes(&content);
        assert!(after.len() == 3 && after.iter().sum::<usize>() <= OPENING, "{after:?}");
        for (at, block) in content.iter().enumerate().skip(1) {
            let Block::Image { data, media_type, source, width, height } = block else { panic!() };
            let shown = image::load_from_memory(&decoded(data).unwrap()).unwrap();
            assert_eq!((shown.width(), shown.height(), media_type.as_str(), source.clone()), (*width, *height, "image/jpeg", format!("{at}.png")));
        }
        // What fits is not touched.
        let small = block(&plain_png(&image::RgbaImage::from_pixel(40, 40, image::Rgba([1, 2, 3, 255]))), "image/png", "s.png".into(), 40, 40);
        let Block::Image { data: before, .. } = small.clone() else { panic!() };
        let mut content = vec![small];
        fit(&mut content);
        assert!(matches!(&content[0], Block::Image { data, .. } if *data == before));
    }

    #[test]
    fn what_cannot_be_kept_exactly_is_sent_as_it_is() {
        let deep = image::ImageBuffer::from_fn(64, 64, |x, y| image::Rgb([x as u16 * 999, y as u16 * 999, 7u16]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb16(deep).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        assert!(smaller_png(&bytes.into_inner()).is_none());
        assert!(smaller_png(b"not a picture").is_none());
        let jpeg = vec![0xff; SMALL + 1];
        let Block::Image { data, media_type, .. } = block(&jpeg, "image/jpeg", "a.jpg".into(), 8, 8) else { panic!() };
        assert_eq!((data, media_type.as_str()), (super::super::fs_tools::base64(&jpeg), "image/jpeg"));
    }
}
