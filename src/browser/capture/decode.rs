//! `GET /decode` (B §7): server-side QR/barcode decode of a captured region,
//! so the model never transcribes modules or bar widths by eye.
//!
//! # Decoder and format set (spec open item 8, settled)
//!
//! Pyris decodes with pyzbar (zbar). This port decodes with `rxing` (a pure
//! Rust port of ZXing; no system library), and reports formats under zbar's
//! `type` names so callers keyed on Pyris's output keep working:
//!
//! | rxing | `format` | note |
//! |---|---|---|
//! | QR_CODE | `QRCODE` | |
//! | EAN_13 | `EAN13` | ISBNs too (zbar's ISBN10/13 are off by default) |
//! | UPC_A | `EAN13` | payload with a leading `0`, as zbar reports UPC-A by default |
//! | EAN_8, UPC_E | `EAN8`, `UPCE` | |
//! | CODE_128, CODE_39, CODE_93 | `CODE128`, `CODE39`, `CODE93` | |
//! | ITF | `I25` | |
//! | CODABAR | `CODABAR` | start/stop characters kept, as zbar does |
//! | RSS_14, RSS_EXPANDED | `DATABAR`, `DATABAR_EXP` | |
//! | PDF_417 | `PDF417` | |
//! | DATA_MATRIX, AZTEC, MAXICODE | `DATAMATRIX`, `AZTEC`, `MAXICODE` | **beyond zbar** |
//!
//! The names and the UPC-A / ISBN folding were checked against libzbar 0.23
//! with pyzbar's defaults (no `set_config` calls): a UPC-A comes back as
//! `EAN13` `0036000291452`, an ISBN as `EAN13`, Codabar with its start/stop
//! characters (`A40156B`).
//!
//! Differences from zbar, honestly: this decoder also reads DataMatrix (the
//! endpoint's docstring always promised it; zbar never could), Aztec and
//! MaxiCode; it does not read zbar's SQ code or the EAN-2/EAN-5 add-ons
//! (zbar has those off by default anyway). `box` is in captured-image pixels
//! with zbar's geometry: for 1-D codes x runs from the first bar to the last
//! bar's trailing edge and y over every row whose bars match the decoded row
//! (`h` = last row - first row, as zbar's per-scan-line points give); for a
//! QR code it is the symbol's outer edge, found by walking out of the three
//! finder patterns. Both equal zbar's box exactly on clean axis-aligned
//! codes (unit tests pin the measured zbar values); on skewed, blurred or
//! rotated codes they can differ by a few pixels, and other 2-D formats
//! report the bounding box of the decoder's corner points. Result order is
//! the decoder's, not zbar's.

use super::img::{self, Pixels};
use super::region::{self, Region};
use super::{focused_page, links};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{Request, Response};
use crate::browser::traits::ActionError;
use rxing::{BarcodeFormat, DecodeHints, RXingResult};
use serde_json::{json, Value};

/// One decoded symbol, as Pyris's `results` entries carry it.
#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    /// zbar's `type` name.
    pub format: String,
    pub payload: String,
    /// `[x, y, w, h]` in captured-image pixels.
    pub bbox: [i64; 4],
}

/// The zbar `type` name for an rxing format.
pub fn zbar_name(f: &BarcodeFormat) -> String {
    match f {
        BarcodeFormat::QR_CODE => "QRCODE".into(),
        BarcodeFormat::EAN_13 | BarcodeFormat::UPC_A => "EAN13".into(),
        BarcodeFormat::EAN_8 => "EAN8".into(),
        BarcodeFormat::UPC_E => "UPCE".into(),
        BarcodeFormat::CODE_128 => "CODE128".into(),
        BarcodeFormat::CODE_39 => "CODE39".into(),
        BarcodeFormat::CODE_93 => "CODE93".into(),
        BarcodeFormat::ITF => "I25".into(),
        BarcodeFormat::CODABAR => "CODABAR".into(),
        BarcodeFormat::RSS_14 => "DATABAR".into(),
        BarcodeFormat::RSS_EXPANDED => "DATABAR_EXP".into(),
        BarcodeFormat::PDF_417 => "PDF417".into(),
        BarcodeFormat::DATA_MATRIX => "DATAMATRIX".into(),
        BarcodeFormat::AZTEC => "AZTEC".into(),
        BarcodeFormat::MAXICODE => "MAXICODE".into(),
        BarcodeFormat::MICRO_QR_CODE => "MICROQR".into(),
        BarcodeFormat::RECTANGULAR_MICRO_QR_CODE => "RMQR".into(),
        other => format!("{other:?}").replace('_', "").to_uppercase(),
    }
}

/// The 2-D symbologies (everything else is a 1-D bar code).
fn is_matrix(f: &BarcodeFormat) -> bool {
    matches!(
        f,
        BarcodeFormat::QR_CODE
            | BarcodeFormat::MICRO_QR_CODE
            | BarcodeFormat::RECTANGULAR_MICRO_QR_CODE
            | BarcodeFormat::DATA_MATRIX
            | BarcodeFormat::AZTEC
            | BarcodeFormat::PDF_417
            | BarcodeFormat::MAXICODE
    )
}

/// A grayscale view, optionally transposed (a 1-D code read rotated).
struct View<'a> {
    luma: &'a Pixels,
    transposed: bool,
}

impl View<'_> {
    fn w(&self) -> i64 {
        (if self.transposed {
            self.luma.height
        } else {
            self.luma.width
        }) as i64
    }
    fn h(&self) -> i64 {
        (if self.transposed {
            self.luma.width
        } else {
            self.luma.height
        }) as i64
    }
    fn dark(&self, x: i64, y: i64) -> bool {
        let (px, py) = if self.transposed { (y, x) } else { (x, y) };
        self.luma.data[(py * self.luma.width as i64 + px) as usize] < 128
    }
}

/// zbar's box for a 1-D code read on row `row` between `xa` and `xb`: x from
/// the first bar's leading edge to the last bar's trailing edge, y over every
/// row whose bars match the decoded row (zbar reports a point per scan line
/// that decodes: `h` is last row - first row).
fn bars_box(v: &View, row: i64, xa: f32, xb: f32) -> Option<[i64; 4]> {
    if row < 0 || row >= v.h() {
        return None;
    }
    let (w, h) = (v.w(), v.h());
    let clampx = |x: f32| (x.round() as i64).clamp(0, w - 1);
    let (mut x0, mut x1) = (clampx(xa.min(xb)), clampx(xa.max(xb)));
    // Grow outward through the guard bars: stop at a light run as long as a
    // quiet zone could be (a twentieth of the code's width, at least 3 px).
    let gap = (((x1 - x0) as f32) / 20.0).max(3.0) as i64;
    let mut light = 0;
    let mut x = x0;
    while x > 0 && light < gap {
        x -= 1;
        if v.dark(x, row) {
            x0 = x;
            light = 0;
        } else {
            light += 1;
        }
    }
    let (mut light, mut x) = (0, x1);
    while x + 1 < w && light < gap {
        x += 1;
        if v.dark(x, row) {
            x1 = x;
            light = 0;
        } else {
            light += 1;
        }
    }
    while x0 < x1 && !v.dark(x0, row) {
        x0 += 1;
    }
    while x1 > x0 && !v.dark(x1, row) {
        x1 -= 1;
    }
    let reference: Vec<bool> = (x0..=x1).map(|x| v.dark(x, row)).collect();
    let n = reference.len() as i64;
    let same = |y: i64| {
        let off = (x0..=x1).zip(&reference).filter(|(x, r)| v.dark(*x, y) != **r).count() as i64;
        off * 10 <= n
    };
    let (mut y0, mut y1) = (row, row);
    while y0 > 0 && same(y0 - 1) {
        y0 -= 1;
    }
    while y1 + 1 < h && same(y1 + 1) {
        y1 += 1;
    }
    Some([x0, y0, x1 + 1 - x0, y1 - y0])
}

/// The outer extent `[left, top, right, bottom]` (inclusive) of a QR
/// finder pattern centred near `(x, y)`: from the centre, through the dark
/// core, the light ring and the dark outer ring, in each direction.
fn finder_extent(luma: &Pixels, x: f32, y: f32) -> Option<[i64; 4]> {
    let v = View {
        luma,
        transposed: false,
    };
    let (cx, cy) = (x.round() as i64, y.round() as i64);
    let inside = |x: i64, y: i64| x >= 0 && y >= 0 && x < v.w() && y < v.h();
    if !inside(cx, cy) || !v.dark(cx, cy) {
        return None;
    }
    let walk = |dx: i64, dy: i64| -> Option<i64> {
        let (mut x, mut y) = (cx, cy);
        let mut last_dark = None;
        for want_dark in [true, false, true] {
            let mut n = 0;
            while inside(x + dx, y + dy) && v.dark(x + dx, y + dy) == want_dark {
                x += dx;
                y += dy;
                n += 1;
            }
            if want_dark {
                last_dark = Some(if dx != 0 { x } else { y });
            } else if n == 0 {
                return None;
            }
            if !inside(x + dx, y + dy) && want_dark {
                break;
            }
        }
        last_dark
    };
    Some([walk(-1, 0)?, walk(0, -1)?, walk(1, 0)?, walk(0, 1)?])
}

fn symbol_from(r: &RXingResult, luma: &Pixels) -> Symbol {
    let fmt = r.getBarcodeFormat();
    let mut payload = r.getText().to_string();
    if *fmt == BarcodeFormat::UPC_A {
        payload = format!("0{payload}");
    }
    let pts = r.getPoints();
    let mut bbox = [0i64; 4];
    if !pts.is_empty() {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in pts {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        let mut refined = None;
        if !is_matrix(fmt) {
            if y1 - y0 <= 1.0 {
                let v = View {
                    luma,
                    transposed: false,
                };
                refined = bars_box(&v, ((y0 + y1) / 2.0).round() as i64, x0, x1);
            } else if x1 - x0 <= 1.0 {
                let v = View { luma, transposed: true };
                refined = bars_box(&v, ((x0 + x1) / 2.0).round() as i64, y0, y1).map(|b| [b[1], b[0], b[3], b[2]]);
            }
        } else if *fmt == BarcodeFormat::QR_CODE {
            // rxing's QR detector reports the symbol's four corners; ZXing's
            // classic one the three finder-pattern centres (+ alignment).
            // zbar's polygon is the outer corners, so centres are walked out
            // to the finders' outer edges.
            let centres: Vec<[i64; 4]> = pts
                .iter()
                .take(3)
                .filter_map(|p| {
                    let e = finder_extent(luma, p.x, p.y)?;
                    let module = (e[2] - e[0] + 1) as f32 / 7.0;
                    let (mx, my) = ((e[0] + e[2] + 1) as f32 / 2.0, (e[1] + e[3] + 1) as f32 / 2.0);
                    ((p.x - mx).abs() <= module && (p.y - my).abs() <= module).then_some(e)
                })
                .collect();
            if centres.len() == 3 {
                let l = centres.iter().map(|e| e[0]).min().unwrap_or(0);
                let t = centres.iter().map(|e| e[1]).min().unwrap_or(0);
                let r = centres.iter().map(|e| e[2]).max().unwrap_or(0);
                let b = centres.iter().map(|e| e[3]).max().unwrap_or(0);
                refined = Some([l, t, r + 1 - l, b + 1 - t]);
            }
        }
        // Corner points sit on pixel centres (`edge + 0.5`): floor gives the
        // edges zbar reports.
        bbox = refined.unwrap_or_else(|| {
            let (bx, by) = (x0.floor() as i64, y0.floor() as i64);
            [bx, by, x1.floor() as i64 - bx, y1.floor() as i64 - by]
        });
    }
    Symbol {
        format: zbar_name(fmt),
        payload,
        bbox,
    }
}

/// Every symbol in a grayscale image (`pyzbar.decode(im)`).
pub fn decode_symbols(luma: &Pixels) -> Vec<Symbol> {
    let mut hints = DecodeHints {
        TryHarder: Some(true),
        ReturnCodabarStartEnd: Some(true),
        ..Default::default()
    };
    let found =
        rxing::helpers::detect_multiple_in_luma_with_hints(luma.data.clone(), luma.width, luma.height, &mut hints)
            .unwrap_or_default();
    found
        .iter()
        .filter(|r| *r.getBarcodeFormat() != BarcodeFormat::UPC_EAN_EXTENSION)
        .map(|r| symbol_from(r, luma))
        .collect()
}

/// pyris: `decode(req)`: `GET /decode`. Query: `clip=x,y,w,h` |
/// `clip_index=N` (neither: the full viewport), `quality`, `timeout`. Never
/// served from the frame store.
pub async fn decode(state: std::sync::Arc<DaemonState>, req: Request) -> Result<Response, ActionError> {
    if state.instance().is_none() {
        return Ok(Response::json(400, json!({"error": "no session"})));
    }
    let links = links(&state);
    let page = focused_page(&state).await?;
    let (data, clip_desc, blank) = match region::capture_region(&page, &links, &req).await? {
        Region::Invalid(resp) => return Ok(resp),
        Region::Captured {
            data, clip_desc, blank, ..
        } => (data, clip_desc, blank),
    };
    // `Image.open(data).convert('L')`: not flattened.
    let luma = img::open(&data)
        .map_err(|e| ActionError::new(e.type_name, e.message))?
        .luma();
    let results: Vec<Value> = decode_symbols(&luma)
        .into_iter()
        .map(|s| {
            json!({
                "format": s.format,
                "payload": s.payload,
                "box": {"x": s.bbox[0], "y": s.bbox[1], "w": s.bbox[2], "h": s.bbox[3]},
            })
        })
        .collect();
    let mut out = json!({
        "ok": true,
        "found": !results.is_empty(),
        "results": results,
        "blank_suspected": blank,
    });
    if let Some(c) = clip_desc.filter(|c| !c.is_empty()) {
        out["clip"] = Value::String(c);
    }
    Ok(Response::ok(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zbar_names() {
        assert_eq!(zbar_name(&BarcodeFormat::QR_CODE), "QRCODE");
        assert_eq!(zbar_name(&BarcodeFormat::ITF), "I25");
        assert_eq!(zbar_name(&BarcodeFormat::UPC_A), "EAN13");
        assert_eq!(zbar_name(&BarcodeFormat::DATA_MATRIX), "DATAMATRIX");
        assert_eq!(zbar_name(&BarcodeFormat::TELEPEN), "TELEPEN");
    }

    /// An EAN-13 drawn as zbar's probe drew it: 3 px modules, 12-module
    /// quiet zone, bars on rows 10..=99.
    fn ean13_image(digits: &str) -> Pixels {
        const L: [&str; 10] = [
            "0001101", "0011001", "0010011", "0111101", "0100011", "0110001", "0101111", "0111011", "0110111",
            "0001011",
        ];
        const G: [&str; 10] = [
            "0100111", "0110011", "0011011", "0100001", "0011101", "0111001", "0000101", "0010001", "0001001",
            "0010111",
        ];
        const R: [&str; 10] = [
            "1110010", "1100110", "1101100", "1000010", "1011100", "1001110", "1010000", "1000100", "1001000",
            "1110100",
        ];
        const PARITY: [&str; 10] = [
            "LLLLLL", "LLGLGG", "LLGGLG", "LLGGGL", "LGLLGG", "LGGLLG", "LGGGLL", "LGLGLG", "LGLGGL", "LGGLGL",
        ];
        let d: Vec<usize> = digits.bytes().map(|b| (b - b'0') as usize).collect();
        let mut bits = String::from("101");
        for (i, c) in d[1..7].iter().enumerate() {
            bits += if PARITY[d[0]].as_bytes()[i] == b'L' {
                L[*c]
            } else {
                G[*c]
            };
        }
        bits += "01010";
        for c in &d[7..] {
            bits += R[*c];
        }
        bits += "101";
        let (m, quiet, top, h) = (3u32, 12u32, 10u32, 90u32);
        let w = (bits.len() as u32 + 2 * quiet) * m;
        let mut p = Pixels::filled(w, h + 2 * top, &[255]);
        for (i, b) in bits.bytes().enumerate() {
            if b == b'1' {
                for y in top..top + h {
                    for x in (quiet + i as u32) * m..(quiet + i as u32 + 1) * m {
                        p.data[(y * w + x) as usize] = 0;
                    }
                }
            }
        }
        p
    }

    #[test]
    fn one_d_codes_report_as_zbar_does() {
        // zbar 0.23 (pyzbar's defaults) on these exact images:
        // EAN13 4006381333931 / 0036000291452 (a UPC-A) / 9780306406157 (an
        // ISBN), each with box (36, 10, 285, 89).
        for (digits, want) in [
            ("4006381333931", "4006381333931"),
            ("0036000291452", "0036000291452"),
            ("9780306406157", "9780306406157"),
        ] {
            let got = decode_symbols(&ean13_image(digits));
            assert_eq!(
                got,
                vec![Symbol {
                    format: "EAN13".into(),
                    payload: want.into(),
                    bbox: [36, 10, 285, 89]
                }],
                "{digits}"
            );
        }
    }

    fn render(m: &rxing::common::BitMatrix, scale: u32, margin: u32) -> Pixels {
        let (mw, mh) = (m.getWidth(), m.getHeight());
        let (w, h) = (mw * scale + 2 * margin, mh * scale + 2 * margin);
        let mut p = Pixels::filled(w, h, &[255]);
        for y in 0..h - 2 * margin {
            for x in 0..w - 2 * margin {
                if m.get(x / scale, y / scale) {
                    p.data[((y + margin) * w + x + margin) as usize] = 0;
                }
            }
        }
        p
    }

    #[test]
    fn matrix_codes_round_trip_with_symbol_boxes() {
        use rxing::Writer;
        let qr = rxing::MultiFormatWriter
            .encode_with_hints(
                "https://example.test/q",
                &BarcodeFormat::QR_CODE,
                0,
                0,
                &rxing::EncodeHints {
                    Margin: Some("0".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let modules = qr.getWidth();
        let im = render(&qr, 4, 20);
        let got = decode_symbols(&im);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].format.as_str(), got[0].payload.as_str()),
            ("QRCODE", "https://example.test/q")
        );
        let side = (modules * 4) as i64;
        let b = got[0].bbox;
        // zbar 0.23 on this exact image: (20, 20, 100, 100).
        assert_eq!(b, [20, 20, side, side]);

        let dm = rxing::MultiFormatWriter
            .encode("WP4-DM", &BarcodeFormat::DATA_MATRIX, 0, 0)
            .unwrap();
        let im = render(&dm, 6, 24);
        let got = decode_symbols(&im);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(
            (got[0].format.as_str(), got[0].payload.as_str()),
            ("DATAMATRIX", "WP4-DM")
        );
    }

    #[test]
    fn nothing_in_a_blank_image() {
        let white = Pixels::filled(64, 64, &[255]);
        assert!(decode_symbols(&white).is_empty());
    }
}
