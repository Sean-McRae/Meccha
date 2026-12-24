//! Image primitives with Pillow's semantics (Part B §5.1, §5.2, §5.5 and the
//! PIL calls behind /diff, /align, /decode and the visual tracker).
//!
//! Pyris does its pixel work in Pillow, and several results are contractual
//! (blank detection is exact uniformity, /align scores are exact sums, the
//! stagnation tracker thresholds a grayscale fingerprint), so the operations
//! here follow Pillow 10's own integer arithmetic rather than a generic
//! image library's:
//!
//! - [`open`]: PIL's mode model. A PNG keeps its source colour type (`P`,
//!   `L`, `LA`, `RGB`, `RGBA`, 16-bit grey as `I;16`) and whether it carried
//!   a `tRNS` chunk (`'transparency' in im.info`), because `_flatten` and
//!   /align branch on exactly that. JPEG, GIF, WebP and BMP decode through
//!   the `image` crate.
//! - [`Opened::flatten`]: `Image.alpha_composite` over opaque white with
//!   Pillow's 7-bit-precision integer blend, then `convert('RGB')`.
//! - [`luma`]: `convert('L')`, ITU-R 601-2 with Pillow's `L24` rounding.
//! - [`reduce`]: `Image.reduce(factor)`, box averages with Pillow's
//!   reciprocal-multiply rounding, partial edge blocks included.
//! - [`resample`]: `Image.resize` with `BILINEAR`/`BICUBIC` (Pillow's
//!   separable convolution, 22-bit fixed-point coefficients).
//! - [`resize_nearest`]: `Image.resize(.., NEAREST)` (Pillow's affine
//!   nearest-neighbour scale, accumulated source coordinates).
//! - [`draw_rectangle`]: `ImageDraw.rectangle` (outline drawn inward, both
//!   corners inclusive).
//!
//! Known, accepted drift: JPEG decoding goes through zune-jpeg, not
//! libjpeg-turbo, so decoded pixels can differ by a level or two (no
//! contract depends on exact JPEG pixels: uniform blocks decode exactly
//! uniform in both). Encoded PNG bytes differ from Pillow's zlib output;
//! only the pixels are contractual.

use std::io::Cursor;

/// PIL's image mode for an opened file (only the modes Pyris branches on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    L,
    LA,
    Rgb,
    Rgba,
    /// Palette.
    P,
    /// 16-bit greyscale PNG (`I;16`): converting to `L`/`RGB` clips at 255.
    I16,
}

/// The container format PIL would report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    WebP,
    Bmp,
}

/// A raster with 1 (L), 3 (RGB) or 4 (RGBA) interleaved 8-bit channels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    pub data: Vec<u8>,
}

impl Pixels {
    pub fn new(width: u32, height: u32, channels: usize) -> Self {
        Pixels {
            width,
            height,
            channels,
            data: vec![0; width as usize * height as usize * channels],
        }
    }

    pub fn filled(width: u32, height: u32, color: &[u8]) -> Self {
        let n = width as usize * height as usize;
        let mut data = Vec::with_capacity(n * color.len());
        for _ in 0..n {
            data.extend_from_slice(color);
        }
        Pixels {
            width,
            height,
            channels: color.len(),
            data,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> &[u8] {
        let i = (y as usize * self.width as usize + x as usize) * self.channels;
        &self.data[i..i + self.channels]
    }

    fn row(&self, y: usize) -> &[u8] {
        let stride = self.width as usize * self.channels;
        &self.data[y * stride..(y + 1) * stride]
    }

    /// `im.getextrema()` per channel: `(min, max)`.
    pub fn extrema(&self) -> Vec<(u8, u8)> {
        let mut ext = vec![(u8::MAX, u8::MIN); self.channels];
        for px in self.data.chunks_exact(self.channels) {
            for (c, v) in px.iter().enumerate() {
                ext[c].0 = ext[c].0.min(*v);
                ext[c].1 = ext[c].1.max(*v);
            }
        }
        ext
    }
}

/// A Python exception raised while opening or decoding an image.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{type_name}: {message}")]
pub struct ImgError {
    /// `UnidentifiedImageError`, `OSError`, `ValueError`.
    pub type_name: &'static str,
    pub message: String,
}

impl ImgError {
    fn os(message: impl Into<String>) -> Self {
        ImgError {
            type_name: "OSError",
            message: message.into(),
        }
    }
}

/// An image as `Image.open` sees it: its mode, whether it declares
/// transparency, and its pixels as `convert('RGBA')` would give them.
#[derive(Debug, Clone)]
pub struct Opened {
    pub width: u32,
    pub height: u32,
    pub mode: Mode,
    /// `'transparency' in im.info` (a PNG `tRNS` chunk; a GIF with a
    /// transparent index).
    pub transparency: bool,
    pub format: Format,
    rgba: Vec<u8>,
}

/// `Image.open(io.BytesIO(data))` plus a full load.
pub fn open(data: &[u8]) -> Result<Opened, ImgError> {
    open_named(data, None)
}

/// `Image.open(path)` plus a full load; errors name the file as PIL does.
pub fn open_path(path: &std::path::Path) -> Result<Opened, ImgError> {
    let data = std::fs::read(path).map_err(|e| ImgError::os(e.to_string()))?;
    open_named(&data, Some(&path.to_string_lossy()))
}

fn open_named(data: &[u8], name: Option<&str>) -> Result<Opened, ImgError> {
    let unidentified = || ImgError {
        type_name: "UnidentifiedImageError",
        message: match name {
            Some(n) => format!("cannot identify image file {}", super::super::pyfmt::py_repr_str(n)),
            None => "cannot identify image file <_io.BytesIO object>".to_string(),
        },
    };
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return decode_png(data);
    }
    let format = match image::guess_format(data) {
        Ok(image::ImageFormat::Jpeg) => Format::Jpeg,
        Ok(image::ImageFormat::Gif) => Format::Gif,
        Ok(image::ImageFormat::WebP) => Format::WebP,
        Ok(image::ImageFormat::Bmp) => Format::Bmp,
        _ => return Err(unidentified()),
    };
    let img = image::load_from_memory(data).map_err(|e| ImgError::os(e.to_string()))?;
    let (width, height) = (img.width(), img.height());
    let color = img.color();
    let rgba = img.into_rgba8().into_raw();
    let (mode, transparency) = match format {
        // PIL opens a GIF as a palette image; its transparent index (if any)
        // is `info['transparency']`.
        Format::Gif => (Mode::P, rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255)),
        _ => (
            match color {
                image::ColorType::L8 | image::ColorType::L16 => Mode::L,
                image::ColorType::La8 | image::ColorType::La16 => Mode::LA,
                c if c.has_alpha() => Mode::Rgba,
                _ => Mode::Rgb,
            },
            false,
        ),
    };
    Ok(Opened {
        width,
        height,
        mode,
        transparency,
        format,
        rgba,
    })
}

fn decode_png(data: &[u8]) -> Result<Opened, ImgError> {
    let mut dec = png::Decoder::new_with_limits(Cursor::new(data), png::Limits { bytes: usize::MAX });
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().map_err(|e| ImgError::os(e.to_string()))?;
    let (src_color, src_depth, transparency, width, height) = {
        let info = reader.info();
        (
            info.color_type,
            info.bit_depth,
            info.trns.is_some(),
            info.width,
            info.height,
        )
    };
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| ImgError::os("image too large"))?;
    let mut buf = vec![0u8; size];
    let out = reader.next_frame(&mut buf).map_err(|e| ImgError::os(e.to_string()))?;
    let mode = match src_color {
        png::ColorType::Grayscale if src_depth == png::BitDepth::Sixteen => Mode::I16,
        png::ColorType::Grayscale => Mode::L,
        png::ColorType::GrayscaleAlpha => Mode::LA,
        png::ColorType::Rgb => Mode::Rgb,
        png::ColorType::Rgba => Mode::Rgba,
        png::ColorType::Indexed => Mode::P,
    };
    let n = width as usize * height as usize;
    let mut rgba = Vec::with_capacity(n * 4);
    let wide = out.bit_depth == png::BitDepth::Sixteen;
    let bps = if wide { 2 } else { 1 };
    // A 16-bit sample: PIL's unpackers keep the high byte, except `I;16`
    // to L/RGB, which clips the full value at 255.
    let sample = |s: &[u8]| -> u8 {
        if !wide {
            s[0]
        } else if mode == Mode::I16 {
            u16::from_be_bytes([s[0], s[1]]).min(255) as u8
        } else {
            s[0]
        }
    };
    for y in 0..height as usize {
        let line = &buf[y * out.line_size..(y + 1) * out.line_size];
        let spp = match out.color_type {
            png::ColorType::Grayscale => 1,
            png::ColorType::GrayscaleAlpha => 2,
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Indexed => return Err(ImgError::os("unexpanded palette")),
        };
        for px in line.chunks_exact(spp * bps).take(width as usize) {
            let s = |i: usize| sample(&px[i * bps..(i + 1) * bps]);
            match out.color_type {
                png::ColorType::Grayscale => {
                    let g = s(0);
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
                png::ColorType::GrayscaleAlpha => {
                    let g = s(0);
                    rgba.extend_from_slice(&[g, g, g, px[bps]]);
                }
                png::ColorType::Rgb => rgba.extend_from_slice(&[s(0), s(1), s(2), 255]),
                png::ColorType::Rgba => rgba.extend_from_slice(&[s(0), s(1), s(2), px[3 * bps]]),
                png::ColorType::Indexed => {}
            }
        }
    }
    Ok(Opened {
        width,
        height,
        mode,
        transparency,
        format: Format::Png,
        rgba,
    })
}

impl Opened {
    /// `_flatten`'s test: `mode in ('RGBA', 'LA') or (mode == 'P' and
    /// 'transparency' in im.info)`.
    pub fn needs_flatten(&self) -> bool {
        matches!(self.mode, Mode::Rgba | Mode::LA) || (self.mode == Mode::P && self.transparency)
    }

    /// /align's test: `mode in ('RGBA', 'LA') or 'transparency' in im.info`.
    pub fn has_alpha(&self) -> bool {
        matches!(self.mode, Mode::Rgba | Mode::LA) || self.transparency
    }

    /// pyris: `_flatten(im)`: RGB with any transparency composited over
    /// white (never a bare RGB convert, which turns alpha-0 regions black).
    pub fn flatten(&self) -> Pixels {
        if !self.needs_flatten() {
            return self.rgb();
        }
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for px in self.rgba.as_chunks::<4>().0.iter() {
            let c = alpha_composite_px([255, 255, 255, 255], [px[0], px[1], px[2], px[3]]);
            out.extend_from_slice(&c[..3]);
        }
        Pixels {
            width: self.width,
            height: self.height,
            channels: 3,
            data: out,
        }
    }

    /// `im.convert('RGB')`: alpha (and declared transparency) dropped, the
    /// stored colours kept.
    pub fn rgb(&self) -> Pixels {
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize * 3);
        for px in self.rgba.as_chunks::<4>().0.iter() {
            out.extend_from_slice(&px[..3]);
        }
        Pixels {
            width: self.width,
            height: self.height,
            channels: 3,
            data: out,
        }
    }

    /// `im.convert('RGBA')` (declared transparency becomes alpha).
    pub fn rgba(&self) -> Pixels {
        Pixels {
            width: self.width,
            height: self.height,
            channels: 4,
            data: self.rgba.clone(),
        }
    }

    /// `im.convert('L')`.
    pub fn luma(&self) -> Pixels {
        luma(&self.rgb())
    }
}

/// One pixel of `Image.alpha_composite(dst, src)` (Pillow AlphaComposite.c,
/// 7 bits of blend precision).
pub fn alpha_composite_px(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    const PRECISION_BITS: u32 = 7;
    let shift_div255 = |a: u32| ((a >> 8) + a) >> 8;
    if src[3] == 0 {
        return dst;
    }
    let sa = src[3] as u32;
    let blend = dst[3] as u32 * (255 - sa);
    let outa255 = sa * 255 + blend;
    let coef1 = sa * 255 * 255 * (1 << PRECISION_BITS) / outa255;
    let coef2 = 255 * (1 << PRECISION_BITS) - coef1;
    let ch = |s: u8, d: u8| -> u8 {
        let tmp = s as u32 * coef1 + d as u32 * coef2;
        (shift_div255(tmp + (0x80 << PRECISION_BITS)) >> PRECISION_BITS) as u8
    };
    [
        ch(src[0], dst[0]),
        ch(src[1], dst[1]),
        ch(src[2], dst[2]),
        shift_div255(outa255 + 0x80) as u8,
    ]
}

/// `convert('L')` of an RGB (or RGBA) raster: Pillow's `L24` rounding of
/// `R*299/1000 + G*587/1000 + B*114/1000`.
pub fn luma(p: &Pixels) -> Pixels {
    if p.channels == 1 {
        return p.clone();
    }
    let data = p
        .data
        .chunks_exact(p.channels)
        .map(|c| ((c[0] as u32 * 19595 + c[1] as u32 * 38470 + c[2] as u32 * 7471 + 0x8000) >> 16) as u8)
        .collect();
    Pixels {
        width: p.width,
        height: p.height,
        channels: 1,
        data,
    }
}

/// Pillow Reduce.c `division_UINT32(divider, 8)`, single-precision as in C.
fn reduce_multiplier(divider: u32) -> u32 {
    let max_dividend = (256u32 * divider) as f32;
    let max_int = 4_294_967_296.0f32;
    (max_int / max_dividend) as u32
}

/// `Image.reduce(factor)`: each `factor`x`factor` block averaged; the
/// right/bottom partial blocks are averaged over the pixels they have
/// (output `ceil(w/f)` x `ceil(h/f)`).
pub fn reduce(p: &Pixels, factor: u32) -> Pixels {
    if factor <= 1 {
        return p.clone();
    }
    let f = factor as usize;
    let (w, h, ch) = (p.width as usize, p.height as usize, p.channels);
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = Pixels::new(ow as u32, oh as u32, ch);
    for oy in 0..oh {
        let (y0, y1) = (oy * f, ((oy + 1) * f).min(h));
        for ox in 0..ow {
            let (x0, x1) = (ox * f, ((ox + 1) * f).min(w));
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let mult = reduce_multiplier(n);
            let amend = n / 2;
            for c in 0..ch {
                let mut ss: u32 = 0;
                for y in y0..y1 {
                    let row = p.row(y);
                    for x in x0..x1 {
                        ss += row[x * ch + c] as u32;
                    }
                }
                out.data[(oy * ow + ox) * ch + c] = ((ss + amend).wrapping_mul(mult) >> 24) as u8;
            }
        }
    }
    out
}

/// A Pillow resampling filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Bilinear,
    Bicubic,
}

impl Filter {
    fn support(self) -> f64 {
        match self {
            Filter::Bilinear => 1.0,
            Filter::Bicubic => 2.0,
        }
    }
    fn eval(self, x: f64) -> f64 {
        let x = x.abs();
        match self {
            Filter::Bilinear => {
                if x < 1.0 {
                    1.0 - x
                } else {
                    0.0
                }
            }
            Filter::Bicubic => {
                let a = -0.5;
                if x < 1.0 {
                    ((a + 2.0) * x - (a + 3.0)) * x * x + 1.0
                } else if x < 2.0 {
                    (((x - 5.0) * x + 8.0) * x - 4.0) * a
                } else {
                    0.0
                }
            }
        }
    }
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

/// Pillow `precompute_coeffs` + `normalize_coeffs_8bpc`: per output index,
/// `(first source index, tap count)` and the fixed-point taps.
fn coeffs(in_size: usize, out_size: usize, filter: Filter) -> (usize, Vec<(usize, usize)>, Vec<i32>) {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = filter.support() * filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size);
    let mut kk = vec![0i32; out_size * ksize];
    let mut k = vec![0f64; ksize];
    for xx in 0..out_size {
        let center = (xx as f64 + 0.5) * scale;
        let ss = 1.0 / filterscale;
        let xmin = ((center - support + 0.5) as i64).max(0) as usize;
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) as usize;
        let xmax = xmax.saturating_sub(xmin);
        let mut ww = 0.0;
        for (x, kx) in k.iter_mut().enumerate().take(xmax) {
            let w = filter.eval((x as f64 + xmin as f64 - center + 0.5) * ss);
            *kx = w;
            ww += w;
        }
        for x in 0..ksize {
            let v = if x < xmax {
                if ww != 0.0 {
                    k[x] / ww
                } else {
                    k[x]
                }
            } else {
                0.0
            };
            let scaled = v * (1u32 << PRECISION_BITS) as f64;
            kk[xx * ksize + x] = if v < 0.0 {
                (-0.5 + scaled) as i32
            } else {
                (0.5 + scaled) as i32
            };
        }
        bounds.push((xmin, xmax));
    }
    (ksize, bounds, kk)
}

fn clip8(v: i64) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// `Image.resize((w, h), BILINEAR | BICUBIC)` (Pillow Resample.c, 8 bits per
/// channel: horizontal pass over the rows the vertical pass needs, then the
/// vertical pass).
pub fn resample(p: &Pixels, out_w: u32, out_h: u32, filter: Filter) -> Pixels {
    let (w, h, ch) = (p.width as usize, p.height as usize, p.channels);
    let (ow, oh) = (out_w as usize, out_h as usize);
    if ow == w && oh == h {
        return p.clone();
    }
    let (ksize_h, bounds_h, kk_h) = coeffs(w, ow, filter);
    let (ksize_v, mut bounds_v, kk_v) = coeffs(h, oh, filter);
    let need_h = ow != w;
    let need_v = oh != h;
    let mut cur = p.clone();
    if need_h {
        let first = bounds_v[0].0;
        let last = bounds_v[oh - 1].0 + bounds_v[oh - 1].1;
        for b in bounds_v.iter_mut() {
            b.0 -= first;
        }
        let rows = last - first;
        let mut tmp = Pixels::new(ow as u32, rows as u32, ch);
        for yy in 0..rows {
            let src = p.row(yy + first);
            for (xx, &(xmin, xmax)) in bounds_h.iter().enumerate() {
                let k = &kk_h[xx * ksize_h..xx * ksize_h + ksize_h];
                for c in 0..ch {
                    let mut ss: i64 = 1 << (PRECISION_BITS - 1);
                    for x in 0..xmax {
                        ss += src[(x + xmin) * ch + c] as i64 * k[x] as i64;
                    }
                    tmp.data[(yy * ow + xx) * ch + c] = clip8(ss);
                }
            }
        }
        cur = tmp;
    }
    if need_v {
        let cw = cur.width as usize;
        let mut out = Pixels::new(cw as u32, oh as u32, ch);
        for (yy, &(ymin, ymax)) in bounds_v.iter().enumerate() {
            let k = &kk_v[yy * ksize_v..yy * ksize_v + ksize_v];
            for xx in 0..cw {
                for c in 0..ch {
                    let mut ss: i64 = 1 << (PRECISION_BITS - 1);
                    for y in 0..ymax {
                        ss += cur.data[((y + ymin) * cw + xx) * ch + c] as i64 * k[y] as i64;
                    }
                    out.data[(yy * cw + xx) * ch + c] = clip8(ss);
                }
            }
        }
        cur = out;
    }
    cur
}

/// `Image.resize((w, h), NEAREST)` (Pillow `ImagingScaleAffine`: source
/// coordinates accumulated in doubles from the pixel centres).
pub fn resize_nearest(p: &Pixels, out_w: u32, out_h: u32) -> Pixels {
    let (w, h, ch) = (p.width as usize, p.height as usize, p.channels);
    let (ow, oh) = (out_w as usize, out_h as usize);
    if ow == w && oh == h {
        return p.clone();
    }
    let a0 = w as f64 / ow as f64;
    let a4 = h as f64 / oh as f64;
    let coord = |v: f64| -> i64 {
        if v < 0.0 {
            -1
        } else {
            v as i64
        }
    };
    let mut xin = vec![None; ow];
    let mut xo = a0 * 0.5;
    for slot in xin.iter_mut() {
        let x = coord(xo);
        if x >= 0 && (x as usize) < w {
            *slot = Some(x as usize);
        }
        xo += a0;
    }
    let mut out = Pixels::new(out_w, out_h, ch);
    let mut yo = a4 * 0.5;
    for yy in 0..oh {
        let y = coord(yo);
        yo += a4;
        if y < 0 || y as usize >= h {
            continue;
        }
        let src = p.row(y as usize);
        for (xx, sx) in xin.iter().enumerate() {
            if let Some(sx) = sx {
                let o = (yy * ow + xx) * ch;
                out.data[o..o + ch].copy_from_slice(&src[sx * ch..sx * ch + ch]);
            }
        }
    }
    out
}

/// PNG compression effort: Pillow's default (`compress_level=6`) or
/// `compress_level=1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngLevel {
    Default,
    Fast,
}

/// `im.save(buf, 'PNG')` for an L, RGB or RGBA raster.
pub fn encode_png(p: &Pixels, level: PngLevel) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, p.width, p.height);
        enc.set_color(match p.channels {
            1 => png::ColorType::Grayscale,
            2 => png::ColorType::GrayscaleAlpha,
            4 => png::ColorType::Rgba,
            _ => png::ColorType::Rgb,
        });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(match level {
            PngLevel::Default => png::Compression::Balanced,
            PngLevel::Fast => png::Compression::Fast,
        });
        // Encoding an in-memory buffer of the declared size cannot fail.
        if let Ok(mut w) = enc.write_header() {
            let _ = w.write_image_data(&p.data);
            let _ = w.finish();
        }
    }
    out
}

/// `bytes[:2] == b'\xff\xd8'`: the file extension tells the truth about
/// the bytes (Pyris writes `.jpg` for these, `.png` otherwise).
pub fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8])
}

fn put(p: &mut Pixels, x: i64, y: i64, color: &[u8]) {
    if x < 0 || y < 0 || x >= p.width as i64 || y >= p.height as i64 {
        return;
    }
    let i = (y as usize * p.width as usize + x as usize) * p.channels;
    p.data[i..i + p.channels].copy_from_slice(&color[..p.channels]);
}

/// Pillow Draw.c `hline`: inclusive span, clipped.
fn hline(p: &mut Pixels, x0: i64, y: i64, x1: i64, color: &[u8]) {
    if y < 0 || y >= p.height as i64 {
        return;
    }
    let (mut a, mut b) = if x0 > x1 { (x1, x0) } else { (x0, x1) };
    a = a.max(0);
    b = b.min(p.width as i64 - 1);
    for x in a..=b {
        put(p, x, y, color);
    }
}

/// Pillow Draw.c `line` for the vertical/horizontal case the rectangle uses
/// (start inclusive, end exclusive).
fn vline(p: &mut Pixels, x: i64, y0: i64, y1: i64, color: &[u8]) {
    let (dy, ys) = if y1 < y0 { (y0 - y1, -1) } else { (y1 - y0, 1) };
    let mut y = y0;
    for _ in 0..dy {
        put(p, x, y, color);
        y += ys;
    }
}

/// `ImageDraw.rectangle([x0, y0, x1, y1], fill=color)` (`fill`) or
/// `(..., outline=color, width=width)`: coordinates truncated to ints, both
/// corners inclusive, the outline drawn inward.
pub fn draw_rectangle(p: &mut Pixels, xy: [f64; 4], color: &[u8], fill: bool, width: i64) {
    let (x0, mut y0, x1, mut y1) = (xy[0] as i64, xy[1] as i64, xy[2] as i64, xy[3] as i64);
    if y0 > y1 {
        std::mem::swap(&mut y0, &mut y1);
    }
    if fill {
        if y0 >= p.height as i64 || y1 < 0 {
            return;
        }
        let ya = y0.max(0);
        let yb = y1.min(p.height as i64);
        for y in ya..=yb {
            hline(p, x0, y, x1, color);
        }
        return;
    }
    let width = if width == 0 { 1 } else { width };
    for i in 0..width {
        hline(p, x0, y0 + i, x1, color);
        hline(p, x0, y1 - i, x1, color);
        vline(p, x1 - i, y0 + width, y1 - width + 1, color);
        vline(p, x0 + i, y0 + width, y1 - width + 1, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic test raster: channel value `(x*37 + y*91 + c*53 + x*y*7) % 256`.
    fn pattern(w: u32, h: u32, ch: usize) -> Pixels {
        let mut p = Pixels::new(w, h, ch);
        for y in 0..h as usize {
            for x in 0..w as usize {
                for c in 0..ch {
                    p.data[(y * w as usize + x) * ch + c] = ((x * 37 + y * 91 + c * 53 + x * y * 7) % 256) as u8;
                }
            }
        }
        p
    }

    // The expected values below were produced by Pillow 10.3.0 on the same
    // pattern (`Image.frombytes('RGB', (w, h), bytes)` then the operation).

    #[test]
    fn luma_matches_pillow_l24() {
        let p = pattern(4, 2, 3);
        assert_eq!(luma(&p).data, vec![43, 80, 117, 154, 134, 178, 193, 87]);
    }

    #[test]
    fn reduce_matches_pillow_including_partial_blocks() {
        let p = pattern(7, 5, 3);
        let r = reduce(&p, 3);
        assert_eq!((r.width, r.height), (3, 2));
        assert_eq!(
            r.data,
            vec![106, 131, 127, 125, 149, 145, 184, 66, 119, 124, 134, 145, 138, 148, 116, 176, 101, 154]
        );
    }

    #[test]
    fn bilinear_and_bicubic_match_pillow() {
        let p = pattern(9, 7, 3);
        let bl = resample(&luma(&p), 4, 3, Filter::Bilinear);
        assert_eq!(
            bl.data,
            vec![125, 128, 134, 123, 129, 139, 136, 128, 138, 127, 137, 134]
        );
        let bc = resample(&p, 5, 4, Filter::Bicubic);
        assert_eq!(
            bc.data[..15].to_vec(),
            vec![63, 118, 161, 129, 140, 138, 112, 143, 161, 139, 116, 123, 85, 137, 138]
        );
        let up = resample(&p, 13, 11, Filter::Bicubic);
        assert_eq!(up.data[..9].to_vec(), vec![0, 45, 98, 10, 63, 115, 39, 92, 148]);
    }

    #[test]
    fn nearest_upscale_matches_pillow() {
        let p = pattern(3, 2, 1);
        let r = resize_nearest(&p, 8, 5);
        assert_eq!(
            r.data,
            vec![
                0, 0, 0, 37, 37, 74, 74, 74, 0, 0, 0, 37, 37, 74, 74, 74, 91, 91, 91, 135, 135, 179, 179, 179, 91, 91,
                91, 135, 135, 179, 179, 179, 91, 91, 91, 135, 135, 179, 179, 179
            ]
        );
    }

    #[test]
    fn alpha_composite_over_white_matches_pillow() {
        assert_eq!(alpha_composite_px([255; 4], [0, 0, 0, 0]), [255, 255, 255, 255]);
        assert_eq!(alpha_composite_px([255; 4], [10, 200, 30, 255]), [10, 200, 30, 255]);
        assert_eq!(alpha_composite_px([255; 4], [10, 200, 30, 128]), [132, 227, 142, 255]);
        assert_eq!(alpha_composite_px([255; 4], [0, 0, 0, 1]), [254, 254, 254, 255]);
    }

    #[test]
    fn rectangle_outline_and_fill_match_pillow() {
        let mut p = Pixels::new(12, 10, 1);
        draw_rectangle(&mut p, [1.7, 2.2, 9.9, 7.5], &[9], false, 2);
        draw_rectangle(&mut p, [3.0, 4.0, 5.0, 5.0], &[5], true, 1);
        let rows: Vec<String> = (0..10)
            .map(|y| (0..12).map(|x| char::from(b'0' + p.pixel(x, y)[0])).collect())
            .collect();
        assert_eq!(
            rows,
            vec![
                "000000000000",
                "000000000000",
                "099999999900",
                "099999999900",
                "099555009900",
                "099555009900",
                "099999999900",
                "099999999900",
                "000000000000",
                "000000000000",
            ]
        );
    }

    #[test]
    fn png_round_trip_keeps_mode_and_transparency() {
        let p = pattern(5, 3, 4);
        let enc = encode_png(&p, PngLevel::Fast);
        let o = open(&enc).unwrap();
        assert_eq!((o.mode, o.transparency, o.format), (Mode::Rgba, false, Format::Png));
        assert!(o.needs_flatten() && o.has_alpha());
        assert_eq!(o.rgba().data, p.data);
        let rgb = encode_png(&pattern(5, 3, 3), PngLevel::Default);
        let o = open(&rgb).unwrap();
        assert_eq!(o.mode, Mode::Rgb);
        assert!(!o.needs_flatten());
        let e = open(b"not an image").unwrap_err();
        assert_eq!(e.type_name, "UnidentifiedImageError");
    }
}
