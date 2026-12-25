//! Pictures on their way to the model. The whole conversation goes to the
//! server with every request, each attached picture again, so one is sent in
//! the smallest form that shows exactly the same pixels, or, where that is
//! still large (a photograph, a rendered scene), as a fine JPEG. Measured on
//! a home network: one screenshot of a 3D scene as PNG held up every reply
//! by eight seconds, as JPEG by one. The file itself is never touched.

use crate::provider::Block;
use std::collections::HashMap;

/// Below this a smaller file is not worth the work.
const SMALL: usize = 8 * 1024;

/// Above this a picture is worth sending as a JPEG: drawings, pages and
/// screens of text stay below it with every pixel.
const LARGE: usize = 160 * 1024;
const QUALITY: u8 = 90;

/// The block for a picture file.
pub fn block(bytes: &[u8], media_type: &str, source: String, width: u32, height: u32) -> Block {
    let mut smaller = if media_type == "image/png" && bytes.len() > SMALL { smaller_png(bytes) } else { None };
    let mut media_type = media_type;
    if let Some(fine) = fine_jpeg(bytes, media_type, smaller.as_ref().map_or(bytes.len(), Vec::len)) {
        (smaller, media_type) = (Some(fine), "image/jpeg");
    }
    Block::Image {
        media_type: media_type.to_string(),
        data: super::fs_tools::base64(smaller.as_deref().unwrap_or(bytes)),
        source,
        width,
        height,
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

/// A large picture as a JPEG of less than half of `now` bytes, in its full
/// size and with its colours at full resolution. `None` where something
/// would be lost that matters: see-through parts, more than one picture.
fn fine_jpeg(bytes: &[u8], media_type: &str, now: usize) -> Option<Vec<u8>> {
    if now <= LARGE || !matches!(media_type, "image/png" | "image/jpeg" | "image/webp") {
        return None;
    }
    if media_type == "image/png" && png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?.info().animation_control.is_some() {
        return None;
    }
    // A photograph that says which way is up keeps saying it.
    if media_type != "image/png" && bytes[..bytes.len().min(64 * 1024)].windows(4).any(|w| w == b"Exif" || w == b"ANIM") {
        return None;
    }
    let pixels = image::load_from_memory(bytes).ok()?;
    if pixels.color().has_alpha() && pixels.to_rgba8().pixels().any(|p| p[3] < 255) {
        return None;
    }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY).encode_image(&pixels.to_rgb8()).ok()?;
    (out.len() * 2 < now).then_some(out)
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
