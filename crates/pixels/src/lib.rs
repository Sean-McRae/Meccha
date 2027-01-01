//! A picture on its way to the model: its pixels are read once, looked at
//! once, and written as a JPEG or as a PNG on all the cores there are. Every
//! pixel is touched, so this crate is optimized in debug builds too.

use flate2::{Compress, Compression, FlushCompress, Status};
use image::{DynamicImage, RgbImage, RgbaImage};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub mod cells;
pub mod ink;
pub mod mark;

/// At most so many threads for one picture or one row of pictures: each
/// holds pixels of its own.
const HANDS: usize = 8;

thread_local! {
    /// Set on a thread that is one of several already.
    static ONE_OF_MANY: Cell<bool> = const { Cell::new(false) };
}

/// Puts back what [`ONE_OF_MANY`] was.
struct OneOfMany(bool);

impl Drop for OneOfMany {
    fn drop(&mut self) {
        ONE_OF_MANY.set(self.0);
    }
}

fn hands() -> usize {
    if ONE_OF_MANY.get() { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get()).min(HANDS) }
}

/// `run` for 0 to `count`, side by side; the results in order.
pub fn at_once<T: Send>(count: usize, run: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let hands = hands().min(count);
    if hands <= 1 {
        return (0..count).map(run).collect();
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let _one = OneOfMany(ONE_OF_MANY.replace(true));
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Relaxed);
            if at >= count {
                return done;
            }
            done.push((at, run(at)));
        }
    };
    let mut all: Vec<(usize, T)> = std::thread::scope(|scope| {
        // This thread is one of them: where the system gives no more, it does
        // all of it.
        let threads: Vec<_> = (1..hands).map_while(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        let mut all = work();
        all.extend(threads.into_iter().flat_map(|t| t.join().unwrap_or_else(|why| std::panic::resume_unwind(why))));
        all
    });
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, result)| result).collect()
}

/// Results of `run` for 0 to `count` up to and with the first that is `good`.
/// The first is mostly good enough; the others are made side by side.
pub fn until<T: Send>(count: usize, run: impl Fn(usize) -> T + Sync, good: impl Fn(&T) -> bool) -> Vec<T> {
    let mut tried = Vec::new();
    while tried.len() < count {
        if tried.len() == 1 && hands() > 1 {
            tried.extend(at_once(count - 1, |at| run(at + 1)));
            let last = tried.iter().position(&good).unwrap_or(count - 1);
            tried.truncate(last + 1);
            break;
        }
        tried.push(run(tried.len()));
        if tried.last().is_some_and(&good) {
            break;
        }
    }
    tried
}

/// The pixels of a picture and what has been found out about them.
pub struct Picture {
    pixels: DynamicImage,
    rgb: OnceLock<RgbImage>,
    edges: OnceLock<bool>,
    clear: OnceLock<bool>,
    jpegs: Mutex<HashMap<u8, Option<Arc<Vec<u8>>>>>,
    _held: Option<Held>,
}

impl Picture {
    pub fn of(pixels: DynamicImage) -> Self {
        Self { pixels, rgb: OnceLock::new(), edges: OnceLock::new(), clear: OnceLock::new(), jpegs: Mutex::default(), _held: None }
    }

    /// The pixels the way up the picture is meant to be seen.
    pub fn read(bytes: &[u8]) -> Option<Self> {
        upright(bytes).map(|(pixels, held)| Self { _held: Some(held), ..Self::of(pixels) })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.pixels.width(), self.pixels.height())
    }

    pub fn pixels(&self) -> &DynamicImage {
        &self.pixels
    }

    fn rgb(&self) -> &RgbImage {
        match &self.pixels {
            DynamicImage::ImageRgb8(pixels) => pixels,
            other => self.rgb.get_or_init(|| other.to_rgb8()),
        }
    }

    /// Even areas with edges between them, as on a page, a screen or a
    /// drawing: most points are exactly like the one beside them. Light on a
    /// surface and grain in a photograph never are.
    pub fn hard_edges(&self) -> bool {
        *self.edges.get_or_init(|| {
            let pixels = self.rgb();
            let same: usize = pixels.rows().map(|mut row| { let mut last = row.next(); row.filter(|p| last.replace(p) == Some(p)).count() }).sum();
            same * 2 > pixels.width() as usize * pixels.height() as usize
        })
    }

    pub fn see_through(&self) -> bool {
        *self.clear.get_or_init(|| self.pixels.color().has_alpha() && match &self.pixels {
            DynamicImage::ImageRgba8(pixels) => pixels.pixels().any(|p| p[3] < 255),
            other => other.to_rgba8().pixels().any(|p| p[3] < 255),
        })
    }

    /// As a JPEG in its full size, its colours at full resolution.
    pub fn jpeg(&self, quality: u8) -> Option<Arc<Vec<u8>>> {
        if let Some(made) = self.jpegs.lock().unwrap().get(&quality) {
            return made.clone();
        }
        let made = jpeg(self.rgb(), quality).map(Arc::new);
        self.jpegs.lock().unwrap().insert(quality, made.clone());
        made
    }

    /// The pixels on the grey a sheet has.
    pub fn flat(&self) -> RgbImage {
        if !self.see_through() {
            return self.rgb().clone();
        }
        let mut flat = RgbImage::new(self.pixels.width(), self.pixels.height());
        for (to, from) in flat.pixels_mut().zip(self.pixels.to_rgba8().pixels()) {
            let a = u32::from(from[3]);
            *to = image::Rgb([0, 1, 2].map(|c| ((u32::from(from[c]) * a + 222 * (255 - a)) / 255) as u8));
        }
        flat
    }

    /// See [`png`].
    pub fn png(&self, most: usize) -> Option<Vec<u8>> {
        match &self.pixels {
            DynamicImage::ImageRgba8(pixels) => png(pixels, most),
            other => png(&other.to_rgba8(), most),
        }
    }
}

/// Bytes the pictures being worked on take, and word of each that is done.
static TAKEN: Mutex<u64> = Mutex::new(0);
static DONE: Condvar = Condvar::new();

/// The memory a picture's pixels take, until this is dropped. Whoever has one
/// asks for no other before.
pub struct Held(u64);

impl Drop for Held {
    fn drop(&mut self) {
        *TAKEN.lock().unwrap() -= self.0;
        DONE.notify_all();
    }
}

/// Room for `need` bytes: large pictures looked at side by side wait for one
/// another where memory is short. `None` for what this machine has no room for
/// at all, as a file of a few bytes may say of itself.
fn held(need: u64) -> Option<Held> {
    let mut taken = TAKEN.lock().unwrap();
    loop {
        // Where the system does not say, as much as most machines have.
        let free = meccha_sys::machine::own_memory().map_or(8 << 30, |m| m.free);
        if taken.saturating_add(need) <= free {
            *taken += need;
            return Some(Held(need));
        }
        if *taken == 0 {
            return None;
        }
        taken = DONE.wait(taken).unwrap();
    }
}

/// The pixels the way up the picture is meant to be seen, and their memory.
pub fn upright(bytes: &[u8]) -> Option<(DynamicImage, Held)> {
    use image::ImageDecoder as _;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let way = decoder.orientation().ok()?;
    // Reading them takes about as much again.
    let held = held(decoder.total_bytes().saturating_mul(2))?;
    let mut pixels = DynamicImage::from_decoder(decoder).ok()?;
    pixels.apply_orientation(way);
    Some((pixels, held))
}

pub fn jpeg(pixels: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(pixels).ok()?;
    Some(out)
}

/// The same pixels in fewer: for a photograph.
pub fn scaled(pixels: &RgbImage, width: u32, height: u32) -> RgbImage {
    image::imageops::thumbnail(pixels, width, height)
}

/// A picture larger than a model is shown, brought to `width` x `height`:
/// the very pixels `image` gives for it, on all the cores there are.
pub fn fitted(pixels: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    let fewer = width < pixels.width() && height < pixels.height() && width * height > 0;
    match pixels {
        DynamicImage::ImageRgb8(p) if fewer => RgbImage::from_raw(width, height, averaged::<3>(p, p.dimensions(), (width, height))).map(DynamicImage::ImageRgb8),
        DynamicImage::ImageRgba8(p) if fewer => RgbaImage::from_raw(width, height, averaged::<4>(p, p.dimensions(), (width, height))).map(DynamicImage::ImageRgba8),
        _ => None,
    }
    .unwrap_or_else(|| pixels.resize_exact(width, height, image::imageops::FilterType::Triangle))
}

/// For each of `to` points in a line which of the `from` count for it, and
/// how much: the nearer the more.
fn shares(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    (0..to)
        .map(|at| {
            let middle = (at as f32 + 0.5) * ratio;
            let left = ((middle - ratio).floor() as i64).clamp(0, i64::from(from) - 1);
            let right = ((middle + ratio).ceil() as i64).clamp(left + 1, i64::from(from));
            let middle = middle - 0.5;
            let mut shares: Vec<f32> = (left..right).map(|i| (1.0 - ((i as f32 - middle) / ratio).abs()).max(0.0)).collect();
            let sum: f32 = shares.iter().fold(0.0, |sum, share| sum + share);
            shares.iter_mut().for_each(|share| *share /= sum);
            (left as usize, shares)
        })
        .collect()
}

fn averaged<const C: usize>(data: &[u8], (width, height): (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let row = width as usize * C;
    let (across, down) = (shares(width, to.0), shares(height, to.1));
    const ROWS: usize = 32;
    let parts = at_once(down.len().div_ceil(ROWS), |part| {
        let mut out = Vec::with_capacity(ROWS * across.len() * C);
        let mut sums = vec![0f32; row];
        for (top, shares) in down.iter().skip(part * ROWS).take(ROWS) {
            sums.fill(0.0);
            for (i, share) in shares.iter().enumerate() {
                for (sum, value) in sums.iter_mut().zip(&data[(top + i) * row..][..row]) {
                    *sum += f32::from(*value) * share;
                }
            }
            for (left, shares) in &across {
                let mut point = [0f32; C];
                for (value, share) in sums[left * C..].chunks_exact(C).zip(shares) {
                    for c in 0..C {
                        point[c] += value[c] * share;
                    }
                }
                out.extend(point.map(|v| v.clamp(0.0, 255.0).round() as u8));
            }
        }
        out
    });
    parts.concat()
}

/// Whether a PNG says something its 8-bit pixels do not: more than one
/// picture, or 16 bits a channel. `None` for what is no PNG.
pub fn png_holds_more(bytes: &[u8]) -> Option<bool> {
    let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
    Some(reader.info().animation_control.is_some() || reader.info().bit_depth == png::BitDepth::Sixteen)
}

/// The pixels as a small PNG: up to 256 colours as a palette, no alpha or
/// colour channel that says nothing, the best compression. `None` as soon as
/// it takes more than `most` bytes.
pub fn png(pixels: &RgbaImage, most: usize) -> Option<Vec<u8>> {
    let (width, height) = pixels.dimensions();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    // Bytes a row, and from a point to the one before it; none where
    // filters gain nothing.
    let (data, row, step) = match palette(pixels) {
        Some(colors) => {
            let (depth, bits) = match colors.len() {
                0..=2 => (png::BitDepth::One, 1),
                3..=4 => (png::BitDepth::Two, 2),
                5..=16 => (png::BitDepth::Four, 4),
                _ => (png::BitDepth::Eight, 8),
            };
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(depth);
            encoder.set_palette(colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>());
            let clear: Vec<u8> = colors.iter().map(|c| c[3]).take_while(|a| *a < 255).collect();
            if !clear.is_empty() {
                encoder.set_trns(clear);
            }
            (packed(pixels, &colors, bits), (width as usize * bits).div_ceil(8), None)
        }
        None => {
            let opaque = pixels.pixels().all(|p| p[3] == 255);
            let gray = pixels.pixels().all(|p| p[0] == p[1] && p[1] == p[2]);
            encoder.set_depth(png::BitDepth::Eight);
            let (color, keep): (_, &[usize]) = match (gray, opaque) {
                (true, true) => (png::ColorType::Grayscale, &[0]),
                (true, false) => (png::ColorType::GrayscaleAlpha, &[0, 3]),
                (false, true) => (png::ColorType::Rgb, &[0, 1, 2]),
                (false, false) => (png::ColorType::Rgba, &[0, 1, 2, 3]),
            };
            encoder.set_color(color);
            let mut data = Vec::with_capacity(width as usize * height as usize * keep.len());
            pixels.pixels().for_each(|p| data.extend(keep.iter().map(|i| p[*i])));
            (data, width as usize * keep.len(), Some(keep.len()))
        }
    };
    let packed = deflated(&data, row, step, most)?;
    let mut writer = encoder.write_header().ok()?;
    writer.write_chunk(png::chunk::IDAT, &packed).ok()?;
    writer.finish().ok()?;
    Some(out)
}

/// About so many bytes of rows go to one thread. What one part holds is not
/// found again in the next, which costs well under a hundredth.
const PART: usize = 512 * 1024;

/// The rows filtered and compressed as a PNG holds them, in parts side by
/// side that make one stream. The same for the same picture on any machine.
fn deflated(data: &[u8], row: usize, step: Option<usize>, most: usize) -> Option<Vec<u8>> {
    let rows = data.len().checked_div(row).filter(|rows| *rows > 0)?;
    let per = (PART / (row + 1)).max(rows.div_ceil(32)).max(1);
    let parts = rows.div_ceil(per);
    let made = AtomicUsize::new(0);
    let done = at_once(parts, |part| {
        let from = part * per;
        let filtered = filtered(data, row, step, from..(from + per).min(rows));
        let packed = squeezed(&filtered, part + 1 == parts, &made, most)?;
        Some((packed, adler(&filtered), filtered.len()))
    });
    let mut out = vec![0x78, 0xda];
    let mut sum = (1, 0);
    for part in done {
        let (packed, one, len) = part?;
        out.extend(packed);
        // As if the sum had gone on over this part.
        sum = ((sum.0 + one.0 + ADLER - 1) % ADLER, (sum.1 + one.1 + (len as u64 % ADLER) * (sum.0 + ADLER - 1)) % ADLER);
    }
    out.extend((((sum.1 << 16) | sum.0) as u32).to_be_bytes());
    Some(out)
}

const ADLER: u64 = 65_521;

fn adler(data: &[u8]) -> (u64, u64) {
    let (mut a, mut b) = (1u64, 0u64);
    for part in data.chunks(1 << 16) {
        for byte in part {
            a += u64::from(*byte);
            b += a;
        }
        a %= ADLER;
        b %= ADLER;
    }
    (a, b)
}

/// One part of a stream, ending where the next can go on. `None` once all
/// parts together have come to more than `most`.
fn squeezed(data: &[u8], last: bool, made: &AtomicUsize, most: usize) -> Option<Vec<u8>> {
    let mut packer = Compress::new(Compression::best(), false);
    let mut out = Vec::with_capacity(data.len() / 3 + 1024);
    let mut parts = data.chunks(32 * 1024).peekable();
    while let Some(mut part) = parts.next() {
        let flush = if parts.peek().is_some() { FlushCompress::None } else if last { FlushCompress::Finish } else { FlushCompress::Sync };
        let came = out.len();
        loop {
            out.reserve(16 * 1024);
            let before = packer.total_in();
            let status = packer.compress_vec(part, &mut out, flush).ok()?;
            part = &part[(packer.total_in() - before) as usize..];
            let over = if flush == FlushCompress::Finish { status == Status::StreamEnd } else { part.is_empty() && out.len() < out.capacity() };
            if over {
                break;
            }
        }
        if made.fetch_add(out.len() - came, Relaxed) + out.len() - came > most {
            return None;
        }
    }
    Some(out)
}

/// Each row behind the number of its filter: the one that leaves the smallest
/// numbers. `step` is `None` where rows stay as they are.
fn filtered(data: &[u8], row: usize, step: Option<usize>, rows: std::ops::Range<usize>) -> Vec<u8> {
    let mut out = Vec::with_capacity(rows.len() * (row + 1));
    let zeros = vec![0u8; row];
    let mut tries = [(); 5].map(|_| vec![0u8; row]);
    for at in rows {
        let this = &data[at * row..(at + 1) * row];
        let Some(step) = step else {
            out.push(0);
            out.extend_from_slice(this);
            continue;
        };
        let above = if at == 0 { &zeros[..] } else { &data[(at - 1) * row..at * row] };
        let [none, sub, up, mean, paeth] = &mut tries;
        none.copy_from_slice(this);
        // The first point has none before it.
        for i in 0..step.min(row) {
            sub[i] = this[i];
            up[i] = this[i].wrapping_sub(above[i]);
            mean[i] = this[i].wrapping_sub(above[i] / 2);
            paeth[i] = up[i];
        }
        for i in step..row {
            sub[i] = this[i].wrapping_sub(this[i - step]);
        }
        for i in step..row {
            up[i] = this[i].wrapping_sub(above[i]);
        }
        for i in step..row {
            mean[i] = this[i].wrapping_sub(((u16::from(this[i - step]) + u16::from(above[i])) / 2) as u8);
        }
        for i in step..row {
            paeth[i] = this[i].wrapping_sub(nearest(this[i - step], above[i], above[i - step]));
        }
        let weight = |row: &Vec<u8>| row.iter().map(|b| u32::from((*b as i8).unsigned_abs())).sum::<u32>();
        let best = (0..5).min_by_key(|filter| weight(&tries[*filter])).unwrap_or(0);
        out.push(best as u8);
        out.extend_from_slice(&tries[best]);
    }
    out
}

/// Which of the points before, above, and above that is nearest to what the
/// three together lead one to expect.
fn nearest(a: u8, b: u8, c: u8) -> u8 {
    let (x, y, z) = (i16::from(a), i16::from(b), i16::from(c));
    let (pa, pb, pc) = ((y - z).abs(), (x - z).abs(), (x + y - 2 * z).abs());
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

/// Every colour used, those with transparency first; `None` past 256.
fn palette(pixels: &RgbaImage) -> Option<Vec<[u8; 4]>> {
    let mut seen = HashSet::new();
    let mut last = None;
    for pixel in pixels.pixels() {
        if last != Some(pixel.0) {
            last = Some(pixel.0);
            if seen.insert(pixel.0) && seen.len() > 256 {
                return None;
            }
        }
    }
    let mut colors: Vec<[u8; 4]> = seen.into_iter().collect();
    colors.sort_by_key(|c| (c[3], *c));
    Some(colors)
}

/// Palette indexes, `bits` each, every row on a byte of its own.
fn packed(pixels: &RgbaImage, colors: &[[u8; 4]], bits: usize) -> Vec<u8> {
    let index: HashMap<[u8; 4], u8> = colors.iter().enumerate().map(|(i, c)| (*c, i as u8)).collect();
    let mut out = Vec::new();
    let mut last = ([0; 4], index.get(&[0; 4]).copied().unwrap_or(0));
    for row in pixels.rows() {
        let (mut byte, mut used) = (0u8, 0);
        for pixel in row {
            if pixel.0 != last.0 {
                last = (pixel.0, index[&pixel.0]);
            }
            byte |= last.1 << (8 - bits - used);
            used += bits;
            if used == 8 {
                out.push(byte);
                (byte, used) = (0, 0);
            }
        }
        if used > 0 {
            out.push(byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_png_made_in_parts_holds_every_pixel() {
        let noise = |x: u32, y: u32| (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(0x85eb_ca6b)).rotate_left(11).wrapping_mul(0xc2b2_ae35) >> 24;
        // Large enough for several parts; smooth, noisy, grey, see-through,
        // with a palette, and one row or one column only.
        let pictures = [
            RgbaImage::from_fn(1300, 1100, |x, y| image::Rgba([(x / 6) as u8, (y / 5) as u8, ((x + y) / 9) as u8, 255])),
            RgbaImage::from_fn(1300, 700, |x, y| image::Rgba([noise(x, y) as u8, noise(y, x) as u8, noise(x + 9, y) as u8, 255])),
            RgbaImage::from_fn(1301, 1100, |x, y| { let v = (noise(x, y) / 8 + x / 8) as u8; image::Rgba([v, v, v, 255]) }),
            RgbaImage::from_fn(900, 800, |x, y| image::Rgba([(x * y) as u8, y as u8, x as u8, (x / 4) as u8])),
            RgbaImage::from_fn(2047, 1500, |x, y| image::Rgba([(x / 40 * 7) as u8, 9, (y / 300) as u8, 255])),
            RgbaImage::from_fn(5000, 1, |x, _| image::Rgba([x as u8, (x / 256) as u8, 3, 255])),
            RgbaImage::from_fn(1, 5000, |_, y| image::Rgba([y as u8, (y / 256) as u8, 3, 255])),
        ];
        for (i, pixels) in pictures.iter().enumerate() {
            let made = png(pixels, usize::MAX).unwrap();
            assert!(image::load_from_memory(&made).unwrap().into_rgba8() == *pixels, "picture {i} changed");
            // The same on one thread, as inside a row of pictures.
            let alone = std::thread::scope(|s| s.spawn(|| { ONE_OF_MANY.set(true); png(pixels, usize::MAX) }).join().unwrap());
            assert!(alone.as_ref() == Some(&made), "picture {i} depends on the cores");
            assert!(png(pixels, 60).is_none(), "picture {i} is given up when it gets too large");
        }
    }

    #[test]
    fn a_picture_brought_to_size_has_the_pixels_it_always_had() {
        let clear = DynamicImage::ImageRgba8(RgbaImage::from_fn(701, 513, |x, y| image::Rgba([(x * y) as u8, (x ^ y) as u8, (x / 3) as u8, (y * 5) as u8])));
        for pixels in [DynamicImage::ImageRgb8(clear.to_rgb8()), clear.clone(), DynamicImage::ImageLuma8(clear.to_luma8())] {
            for (w, h) in [(512, 375), (700, 512), (97, 41), (1, 1), (701, 513), (900, 20)] {
                assert!(fitted(&pixels, w, h) == pixels.resize_exact(w, h, image::imageops::FilterType::Triangle), "{w}x{h}");
            }
        }
    }

    #[test]
    fn a_file_that_says_it_is_huge_is_not_believed() {
        // 60 bytes that speak of a million by a million points.
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(b"IHDR", &[0, 0x0f, 0x42, 0x40, 0, 0x0f, 0x42, 0x40, 8, 6, 0, 0, 0][..]), (b"IDAT", &[0x78, 0xda, 0, 0][..])] {
            let mut sum = flate2::Crc::new();
            sum.update(kind);
            sum.update(data);
            file.extend((data.len() as u32).to_be_bytes());
            file.extend(kind);
            file.extend(data);
            file.extend(sum.sum().to_be_bytes());
        }
        assert!(png_holds_more(&file) == Some(false), "its head can be read");
        assert!(upright(&file).is_none() && Picture::read(&file).is_none());
    }

    #[test]
    fn large_pictures_wait_for_one_another() {
        let free = || meccha_sys::machine::own_memory().map_or(8 << 30, |m| m.free);
        assert!(held(free().saturating_mul(4)).is_none(), "more than there is");
        // One takes most of what there is; the next goes on once it is done.
        let first = held(free() / 4 * 3).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let second = held(free() / 2);
                assert!(second.is_some() && done.load(std::sync::atomic::Ordering::SeqCst));
            });
            std::thread::sleep(std::time::Duration::from_millis(200));
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(first);
        });
        // One that breaks off gives its room back too.
        assert!(std::thread::spawn(|| { let _held = held(1 << 20); panic!("broken") }).join().is_err());
        assert_eq!(at_once(20, |_| held(1 << 20).is_some()), vec![true; 20]);
    }

    #[test]
    fn work_side_by_side_comes_back_in_order() {
        assert_eq!(at_once(100, |i| i * 2), (0..100).map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(at_once(9, |i| at_once(5, |j| i * j).len()), vec![5; 9]);
        assert!(!ONE_OF_MANY.get(), "whoever asked is free again");
        assert!(std::panic::catch_unwind(|| at_once(9, |i| assert!(i < 3))).is_err() && !ONE_OF_MANY.get());
        assert_eq!(until(7, |i| i, |i| *i == 0), vec![0]);
        assert_eq!(until(7, |i| i, |i| *i == 3), vec![0, 1, 2, 3]);
        assert_eq!(until(7, |i| i, |_| false), (0..7).collect::<Vec<_>>());
    }
}
