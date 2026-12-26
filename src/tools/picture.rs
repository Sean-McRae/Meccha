//! Pictures on their way to the model. The whole conversation goes to the
//! server with every request, each attached picture again, so one is made as
//! small as what it shows allows, once, when it is attached; from then on its
//! bytes stay the same and the server keeps what it has read. Drawings, pages
//! and screens of text keep every pixel; a photograph or a rendered scene
//! goes as a JPEG, as fine as the line to the server carries. Measured on a
//! home network: five photographs and renders, 3.3 MB, held up every step of
//! a session by half a minute. The file itself is never touched.

use crate::provider::Block;
use std::collections::HashMap;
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
/// How long the first word took for so many bytes, per model server.
static WAITS: Mutex<Vec<(String, Vec<(f64, f64)>)>> = Mutex::new(Vec::new());
/// Bytes a second as those waits, or an earlier session, tell them.
static SLOW: Mutex<Vec<(String, f64)>> = Mutex::new(Vec::new());
/// Requests looked at for that, and how far apart in size they must lie.
const LOOKED_AT: usize = 24;
const APART: f64 = 256.0 * 1024.0;

/// Characters of base64 text a picture has room for on the slowest and on
/// the fastest line.
const LEAST: usize = 256 * 1024;
/// A picture somebody wants to look at has at least so many pixels along its
/// longer side, whatever the line: fine work is judged by it. Seen: an
/// outline drawn over a photograph 1920 wide arrived 480 wide, and that it
/// ran through a window instead of along the roof was not noticed. The
/// second it saves is spent once; what the picture costs with every later
/// request is saved when it is no longer the newest.
const LOOK: u32 = 1200;
const MOST: usize = 1536 * 1024;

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

/// The first word of an answer took `seconds` after `bytes` had been sent.
/// Behind a relay or a gateway on this machine an upload seems to be gone at
/// once: how much longer larger requests wait tells the pace of the whole way.
pub fn waited(server: &str, bytes: usize, seconds: f64) {
    if cfg!(test) {
        return;
    }
    let seen = {
        let mut all = WAITS.lock().unwrap();
        let at = all.iter().position(|(s, _)| s == server).unwrap_or_else(|| {
            all.push((server.to_string(), Vec::new()));
            all.len() - 1
        });
        let waits = &mut all[at].1;
        if waits.len() == LOOKED_AT {
            waits.remove(0);
        }
        waits.push((bytes as f64, seconds));
        let known = SLOW.lock().unwrap().iter().find(|(s, _)| s == server).map(|(_, rate)| *rate);
        pace_of(waits, known)
    };
    if let Some(pace) = seen {
        let mut slow = SLOW.lock().unwrap();
        slow.retain(|(s, _)| s != server);
        slow.extend(pace.map(|rate| (server.to_string(), rate)));
    }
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

/// The block for a picture file, in its full size.
pub fn block(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> Block {
    sized(bytes, media_type, source, (width, height), room())
}

fn sized(bytes: &[u8], media_type: &str, source: String, (width, height): (u32, u32), room: usize) -> Block {
    // The best a PNG can do for a photograph takes seconds on a busy machine
    // and is thrown away: what is clearly one becomes a JPEG at once.
    let at_once = media_type == "image/png" && bytes.len() > 2 * LARGE && upright(bytes).is_some_and(|p| !hard_edges(&p));
    if let Some((fine, width, height)) = at_once.then(|| fine_jpeg(bytes, media_type, bytes.len(), room)).flatten().filter(|(fine, ..)| fine.len() * 3 <= bytes.len()) {
        return Block::Image { media_type: "image/jpeg".into(), data: super::fs_tools::base64(&fine), source, width, height };
    }
    let smaller = if media_type == "image/png" && bytes.len() > SMALL { smaller_png(bytes) } else { None };
    let now = smaller.as_ref().map_or(bytes.len(), Vec::len);
    if let Some((fine, width, height)) = fine_jpeg(bytes, media_type, now, room) {
        return Block::Image { media_type: "image/jpeg".into(), data: super::fs_tools::base64(&fine), source, width, height };
    }
    Block::Image {
        media_type: media_type.to_string(),
        data: super::fs_tools::base64(smaller.as_deref().unwrap_or(bytes)),
        source,
        width,
        height,
    }
}

/// A picture file looked at as a whole: a photograph or a render that is too
/// heavy for the line in its full size is shown smaller. What needs a closer
/// look is cropped from the file.
pub fn whole(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> Block {
    whole_in(bytes, media_type, source, (width, height), room())
}

fn whole_in(bytes: &[u8], media_type: &str, source: String, size: (u32, u32), room: usize) -> Block {
    if let Some((larger, width, height)) = enlarged(bytes, media_type, size) {
        return Block::Image { media_type: "image/png".into(), data: super::fs_tools::base64(&larger), source, width, height };
    }
    lighter(bytes, media_type, source, size, room)
}

/// The block for what a screen or a page shows, whose points one may click:
/// only a photograph or a rendered scene too heavy for the line is smaller,
/// and then the result says by how much.
pub fn shot(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> (Block, String) {
    shot_in(bytes, media_type, source, (width, height), room())
}

fn shot_in(bytes: &[u8], media_type: &str, source: String, (width, height): (u32, u32), room: usize) -> (Block, String) {
    let block = lighter(bytes, media_type, source, (width, height), room);
    let note = match &block {
        Block::Image { width: w, height: h, .. } if *w > 0 && *w != width => {
            format!(" (Shown at {w}x{h}, the file has {width}x{height}: a point seen here times {:.2} is the point there.)", f64::from(width) / f64::from(*w))
        }
        _ => String::new(),
    };
    (block, note)
}

fn lighter(bytes: &[u8], media_type: &str, source: String, size: (u32, u32), room: usize) -> Block {
    let full = sized(bytes, media_type, source.clone(), size, room);
    let still = matches!(media_type, "image/png" | "image/jpeg" | "image/webp") && !moves(bytes, media_type);
    match &full {
        Block::Image { data, .. } if still && data.len() > room && upright(bytes).is_some_and(|p| !hard_edges(&p) && !see_through(&p)) => {}
        _ => return full,
    }
    let given = Block::Image { media_type: media_type.into(), data: super::fs_tools::base64(bytes), source, width: size.0, height: size.1 };
    let smaller = fitted(given, room, usize::MAX, LOOK);
    match (&smaller, &full) {
        (Block::Image { data: a, .. }, Block::Image { data: b, .. }) if a.len() < b.len() => smaller,
        _ => full,
    }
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
    fitted(picture, most, cost, 0)
}

/// The same, but its longer side keeps `side` pixels, if it has them.
fn fitted(picture: Block, most: usize, cost: usize, side: u32) -> Block {
    let Block::Image { data, source, width, height, .. } = &picture else { return picture };
    let now = tokens(*width, *height);
    if data.len() <= most && now <= cost {
        return picture;
    }
    let less = if now > cost { (cost as f32 / now as f32).sqrt() } else { 1.0 };
    let Some(pixels) = decoded(data).and_then(|bytes| upright(&bytes)) else { return picture };
    // See-through parts show the grey a sheet has.
    let mut flat = image::RgbImage::new(pixels.width(), pixels.height());
    for (to, from) in flat.pixels_mut().zip(pixels.to_rgba8().pixels()) {
        let a = u32::from(from[3]);
        *to = image::Rgb([0, 1, 2].map(|c| ((u32::from(from[c]) * a + 222 * (255 - a)) / 255) as u8));
    }
    let mut best: Option<(String, u32, u32)> = None;
    // Fine writing keeps its size longest, a photograph its smoothness.
    let steps = if hard_edges(&pixels) { [(80, 1.0), (70, 1.0), (60, 1.0), (70, 0.75), (70, 0.55), (60, 0.4), (60, 0.25)] } else { [(80, 1.0), (70, 1.0), (75, 0.75), (75, 0.6), (70, 0.5), (60, 0.4), (60, 0.25)] };
    let least = (side as f32 / flat.width().max(flat.height()).max(1) as f32).min(1.0);
    for (quality, scale) in steps {
        let last = scale * less <= least;
        let (quality, scale) = if last { (quality.max(75), least) } else { (quality, scale * less) };
        let (w, h) = (((flat.width() as f32 * scale) as u32).max(1), ((flat.height() as f32 * scale) as u32).max(1));
        let mut out = Vec::new();
        let sized = if scale < 1.0 { image::imageops::thumbnail(&flat, w, h) } else { flat.clone() };
        if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&sized).is_err() {
            return picture;
        }
        let text = super::fs_tools::base64(&out);
        let fits = text.len() <= most;
        if text.len() < best.as_ref().map_or(if less < 1.0 { usize::MAX } else { data.len() }, |b| b.0.len()) {
            best = Some((text, w, h));
        }
        if fits || last && quality <= 75 {
            break;
        }
    }
    let Some((text, w, h)) = best else { return picture };
    Block::Image { media_type: "image/jpeg".into(), data: text, source: source.clone(), width: w, height: h }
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

/// A sprite or an icon with every pixel drawn as a square of them. A model
/// sees a picture in patches of some 30 pixels: of a figure 32 wide it would
/// see one patch.
fn enlarged(bytes: &[u8], media_type: &str, (width, height): (u32, u32)) -> Option<(Vec<u8>, u32, u32)> {
    let longest = width.max(height);
    if longest == 0 || longest > 256 || !matches!(media_type, "image/png" | "image/jpeg" | "image/webp") || moves(bytes, media_type) {
        return None;
    }
    let times = (768 / longest).min(16);
    let pixels = upright(bytes)?;
    let (width, height) = (pixels.width() * times, pixels.height() * times);
    let mut out = std::io::Cursor::new(Vec::new());
    pixels.resize_exact(width, height, image::imageops::FilterType::Nearest).write_to(&mut out, image::ImageFormat::Png).ok()?;
    let out = out.into_inner();
    Some((smaller_png(&out).unwrap_or(out), width, height))
}

/// The pixels the way up the picture is meant to be seen.
pub fn upright(bytes: &[u8]) -> Option<image::DynamicImage> {
    use image::ImageDecoder as _;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let way = decoder.orientation().ok()?;
    let mut pixels = image::DynamicImage::from_decoder(decoder).ok()?;
    pixels.apply_orientation(way);
    Some(pixels)
}

/// More than one picture in the file.
fn moves(bytes: &[u8], media_type: &str) -> bool {
    match media_type {
        "image/png" => png::Decoder::new(std::io::Cursor::new(bytes)).read_info().map_or(true, |r| r.info().animation_control.is_some()),
        "image/webp" => bytes[..bytes.len().min(64 * 1024)].windows(4).any(|w| w == b"ANIM"),
        _ => false,
    }
}

fn see_through(pixels: &image::DynamicImage) -> bool {
    pixels.color().has_alpha() && pixels.to_rgba8().pixels().any(|p| p[3] < 255)
}

/// Even areas with edges between them, as on a page, a screen or a drawing:
/// most points are exactly like the one beside them. Light on a surface and
/// grain in a photograph never are.
fn hard_edges(pixels: &image::DynamicImage) -> bool {
    let pixels = pixels.to_rgb8();
    let same: usize = pixels.rows().map(|mut row| { let mut last = row.next(); row.filter(|p| last.replace(p) == Some(p)).count() }).sum();
    same * 2 > (pixels.width() as usize * pixels.height() as usize)
}

/// A picture as a JPEG in its full size, with its colours at full
/// resolution: the finest that has room, for a page or a screen never coarse.
/// `None` where that gains too little or something would be lost that
/// matters: see-through parts, more than one picture.
fn fine_jpeg(bytes: &[u8], media_type: &str, now: usize, room: usize) -> Option<(Vec<u8>, u32, u32)> {
    if now <= SMOOTH || !matches!(media_type, "image/png" | "image/jpeg" | "image/webp") || moves(bytes, media_type) {
        return None;
    }
    let pixels = upright(bytes)?;
    let edges = hard_edges(&pixels);
    if (edges && now <= LARGE) || see_through(&pixels) {
        return None;
    }
    let pixels = pixels.to_rgb8();
    let mut out = Vec::new();
    for quality in if edges { &[90, 85][..] } else { &[90, 80, 70][..] } {
        out.clear();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, *quality).encode_image(&pixels).ok()?;
        // What was a JPEG already gains nothing from a finer one.
        if out.len() * 4 / 3 <= room && out.len() * 10 < now * 8 {
            break;
        }
    }
    (out.len() * 10 < now * 8).then(|| (out, pixels.width(), pixels.height()))
}

/// The same pixels as a PNG at least a tenth smaller: up to 256 colours as a
/// palette, no alpha or colour channel that says nothing, the best
/// compression. `None` when that gains too little, or for a file that holds
/// more than one still picture with 8 bits a channel.
fn smaller_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let info = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?.info().clone();
    if info.animation_control.is_some() || info.bit_depth == png::BitDepth::Sixteen {
        return None;
    }
    let pixels = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.into_rgba8();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, info.width, info.height);
    encoder.set_compression(png::Compression::High);
    let data = match palette(&pixels) {
        Some(colors) => {
            let depth = match colors.len() {
                0..=2 => (png::BitDepth::One, 1),
                3..=4 => (png::BitDepth::Two, 2),
                5..=16 => (png::BitDepth::Four, 4),
                _ => (png::BitDepth::Eight, 8),
            };
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(depth.0);
            encoder.set_filter(png::Filter::NoFilter);
            encoder.set_palette(colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>());
            let clear: Vec<u8> = colors.iter().map(|c| c[3]).take_while(|a| *a < 255).collect();
            if !clear.is_empty() {
                encoder.set_trns(clear);
            }
            packed(&pixels, &colors, depth.1)
        }
        None => {
            let opaque = pixels.pixels().all(|p| p[3] == 255);
            let gray = pixels.pixels().all(|p| p[0] == p[1] && p[1] == p[2]);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_filter(png::Filter::Adaptive);
            let (color, keep): (_, &[usize]) = match (gray, opaque) {
                (true, true) => (png::ColorType::Grayscale, &[0]),
                (true, false) => (png::ColorType::GrayscaleAlpha, &[0, 3]),
                (false, true) => (png::ColorType::Rgb, &[0, 1, 2]),
                (false, false) => (png::ColorType::Rgba, &[0, 1, 2, 3]),
            };
            encoder.set_color(color);
            pixels.pixels().flat_map(|p| keep.iter().map(|i| p[*i])).collect()
        }
    };
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&data).ok()?;
    writer.finish().ok()?;
    (out.len() * 10 < bytes.len() * 9).then_some(out)
}

/// Every colour used, those with transparency first; `None` past 256.
fn palette(pixels: &image::RgbaImage) -> Option<Vec<[u8; 4]>> {
    let mut seen = std::collections::HashSet::new();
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
fn packed(pixels: &image::RgbaImage, colors: &[[u8; 4]], bits: usize) -> Vec<u8> {
    let index: HashMap<[u8; 4], u8> = colors.iter().enumerate().map(|(i, c)| (*c, i as u8)).collect();
    let mut out = Vec::new();
    for row in pixels.rows() {
        let (mut byte, mut used) = (0u8, 0);
        for pixel in row {
            byte |= index[&pixel.0] << (8 - bits - used);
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
        let photo = jpeg(&photograph(1800, 1350), 92);
        let whole = |room| sent(&whole_in(&photo, "image/jpeg", "p.jpg".into(), (1800, 1350), room));
        let (_, fast, w, _) = whole(4 * MOST);
        assert_eq!(w, 1800, "a fast line shows it in full");
        for room in [10_000, LEAST, 700_000] {
            let (kind, len, w, h) = whole(room);
            assert!(kind == "image/jpeg" && len < fast && w < 1800 && w >= LOOK, "{room}: {len} at {w}x{h}");
            assert!(len <= room || w == LOOK, "{room}: {len} at {w}x{h}");
            assert!((w as f32 / h as f32 - 4.0 / 3.0).abs() < 0.01);
            assert_eq!(whole(room), (kind, len, w, h), "the same every time");
        }
        // Where coordinates are given in the picture it is never scaled.
        assert_eq!(sent(&sized(&photo, "image/jpeg", "p.jpg".into(), (1800, 1350), LEAST)).2, 1800);
        // Nor is one that has no more pixels than a look needs.
        let little = jpeg(&photograph(1000, 750), 92);
        assert_eq!(sent(&whole_in(&little, "image/jpeg", "l.jpg".into(), (1000, 750), 10_000)).2, 1000);
        // What was seen and stays only to be known again may be smaller.
        let older = |most| sent(&within(whole_in(&photo, "image/jpeg", "p.jpg".into(), (1800, 1350), LEAST), most));
        assert!(older(LEAST / 2).1 <= LEAST / 2);
        // One whose points may be clicked says how to get from one to the other.
        let (block, note) = shot_in(&photo, "image/jpeg", "p.jpg".into(), (1800, 1350), LEAST);
        let (_, len, w, _) = sent(&block);
        assert!(w < 1800 && note.contains(&format!("times {:.2}", 1800.0 / f64::from(w))), "{len} {w} {note}");
        assert_eq!(shot_in(&photo, "image/jpeg", "p.jpg".into(), (1800, 1350), 4 * MOST).1, "");
        // A page: lines of small marks on an even ground.
        let page = image::RgbaImage::from_fn(700, 500, |x, y| {
            let mark = y % 20 < 9 && (x / 2 * 7 + y / 20 * 13) % 11 < 3;
            image::Rgba(if mark { [20, 20, (x % 200) as u8, 255] } else { [250, (y / 20) as u8, 250, 255] })
        });
        let png = plain_png(&page);
        let shown = whole_in(&png, "image/png", "page.png".into(), (700, 500), LEAST);
        let Block::Image { data, media_type, .. } = &shown else { panic!() };
        assert!(media_type == "image/png" && image::load_from_memory(&decoded(data).unwrap()).unwrap().into_rgba8() == page, "every pixel, also on a slow line");
    }

    #[test]
    fn a_sprite_is_shown_enlarged_with_the_same_pixels() {
        let sprite = image::RgbaImage::from_fn(32, 92, |x, y| image::Rgba([(x * 8) as u8, (y * 2) as u8, 90, if x < 4 { 0 } else { 255 }]));
        let shown = whole_in(&plain_png(&sprite), "image/png", "s.png".into(), (32, 92), STAYS);
        let Block::Image { data, width, height, .. } = &shown else { panic!() };
        assert_eq!((*width, *height), (256, 736));
        let seen = image::load_from_memory(&decoded(data).unwrap()).unwrap().into_rgba8();
        assert!(seen.enumerate_pixels().all(|(x, y, p)| p == sprite.get_pixel(x / 8, y / 8)));
        // Where coordinates are given in the picture it keeps its size.
        assert_eq!(sent(&sized(&plain_png(&sprite), "image/png", "s.png".into(), (32, 92), STAYS)).2, 32);
    }

    #[test]
    fn a_render_with_few_colours_is_not_kept_as_a_heavy_png() {
        // Soft light in 60 shades: a palette holds it, badly.
        let photo = photograph(800, 600);
        let render = image::RgbaImage::from_fn(800, 600, |x, y| { let v = photo.get_pixel(x, y)[0] / 4 * 4; image::Rgba([v, v, v / 2, 255]) });
        let png = plain_png(&render);
        let (kind, len, ..) = sent(&sized(&png, "image/png", "r.png".into(), (800, 600), STAYS));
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
        let (_, _, w, h) = sent(&whole_in(&turned, "image/jpeg", "t.jpg".into(), (900, 600), 200_000));
        assert!(h > w, "{w}x{h}");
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
    fn the_room_follows_the_measured_line() {
        for (rate, wanted) in [(None, STAYS), (Some(50_000.0), LEAST), (Some(2_000_000.0), 500_000), (Some(90_000_000.0), MOST)] {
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
