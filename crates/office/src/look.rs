//! What all three kinds of file share: the theme's colors and fonts, fills,
//! lines, shadows, pictures and shapes.

use crate::shape::outline;
use crate::xml::{html, El};
use crate::zip::{base64, Links, Zip};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};

/// What a drawing could not show, and the fonts it asked for.
#[derive(Default)]
pub struct Said {
    pub missing: RefCell<BTreeSet<String>>,
    pub fonts: RefCell<BTreeSet<String>>,
    next: Cell<u32>,
}

impl Said {
    pub fn miss(&self, what: impl Into<String>) {
        self.missing.borrow_mut().insert(what.into());
    }

    /// A name for something on the page that is used once.
    pub fn id(&self) -> String {
        self.next.set(self.next.get() + 1);
        format!("u{}", self.next.get())
    }
}

/// Pixels of a length in English metric units.
pub fn px(emu: f64) -> f64 {
    emu / 9525.
}

pub type Color = [f64; 4];

pub fn css(c: Color) -> String {
    let n = |v: f64| v.round().clamp(0., 255.) as u8;
    if c[3] >= 0.999 { format!("#{:02x}{:02x}{:02x}", n(c[0]), n(c[1]), n(c[2])) } else { format!("rgba({},{},{},{:.3})", n(c[0]), n(c[1]), n(c[2]), c[3]) }
}

pub fn hex(v: &str) -> Option<Color> {
    let v = v.trim_start_matches('#');
    let v = if v.len() == 8 { v.get(2..)? } else { v };
    let n = u32::from_str_radix(v.get(..6)?, 16).ok()?;
    Some([(n >> 16) as f64, (n >> 8 & 255) as f64, (n & 255) as f64, 1.])
}

fn hsl([r, g, b, _]: Color) -> (f64, f64, f64) {
    let (r, g, b) = (r / 255., g / 255., b / 255.);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2., hi - lo);
    if d < 1e-9 {
        return (0., 0., l);
    }
    let s = if l > 0.5 { d / (2. - hi - lo) } else { d / (hi + lo) };
    let h = if hi == r { (g - b) / d + if g < b { 6. } else { 0. } } else if hi == g { (b - r) / d + 2. } else { (r - g) / d + 4. };
    (h / 6., s, l)
}

fn of_hsl(h: f64, s: f64, l: f64, a: f64) -> Color {
    let (s, l) = (s.clamp(0., 1.), l.clamp(0., 1.));
    let q = if l < 0.5 { l * (1. + s) } else { l + s - l * s };
    let p = 2. * l - q;
    let part = |t: f64| {
        let t = t.rem_euclid(1.);
        255. * if t < 1. / 6. { p + (q - p) * 6. * t } else if t < 0.5 { q } else if t < 2. / 3. { p + (q - p) * (2. / 3. - t) * 6. } else { p }
    };
    [part(h + 1. / 3.), part(h), part(h - 1. / 3.), a]
}

/// `c` with its lightness changed.
pub fn lighter(c: Color, by: impl Fn(f64) -> f64) -> Color {
    let (h, s, l) = hsl(c);
    of_hsl(h, s, by(l), c[3])
}

fn linear(v: f64) -> f64 {
    let v = v / 255.;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn gamma(v: f64) -> f64 {
    255. * if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1. / 2.4) - 0.055 }
}

const COLORS: &[&str] = &["srgbClr", "schemeClr", "sysClr", "prstClr", "scrgbClr", "hslClr"];
const FILLS: &[&str] = &["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"];

/// A theme with the names a master or document gives its colors.
#[derive(Default, Clone)]
pub struct Theme {
    pub colors: HashMap<String, Color>,
    pub map: HashMap<String, String>,
    pub major: String,
    pub minor: String,
    formats: El,
    /// What the theme's own pictures are called.
    pub links: Links,
}

impl Theme {
    pub fn new(theme: Option<&El>, map: Option<&El>) -> Theme {
        let mut out = Theme { major: "Calibri Light".into(), minor: "Calibri".into(), ..Theme::default() };
        for (k, v) in [("dk1", "000000"), ("lt1", "FFFFFF"), ("dk2", "44546A"), ("lt2", "E7E6E6"), ("accent1", "4472C4"), ("accent2", "ED7D31"), ("accent3", "A5A5A5"), ("accent4", "FFC000"), ("accent5", "5B9BD5"), ("accent6", "70AD47"), ("hlink", "0563C1"), ("folHlink", "954F72")] {
            out.colors.insert(k.into(), hex(v).unwrap());
        }
        for (k, v) in [("tx1", "dk1"), ("bg1", "lt1"), ("tx2", "dk2"), ("bg2", "lt2")] {
            out.map.insert(k.into(), v.into());
        }
        if let Some(t) = theme {
            for c in t.find("clrScheme").into_iter().flat_map(|s| &s.kids) {
                if let Some(v) = c.kids.first().and_then(|v| v.get("lastClr").or(v.get("val"))).and_then(hex) {
                    out.colors.insert(c.name.clone(), v);
                }
            }
            let font = |kind: &str| t.find(kind).and_then(|f| f.child("latin")).and_then(|l| l.get("typeface")).filter(|f| !f.is_empty()).map(str::to_string);
            out.major = font("majorFont").unwrap_or(out.major);
            out.minor = font("minorFont").unwrap_or(out.minor);
            out.formats = t.find("fmtScheme").cloned().unwrap_or_default();
        }
        for k in ["bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"] {
            if let Some(v) = map.and_then(|m| m.get(k)) {
                out.map.insert(k.into(), v.into());
            }
        }
        out
    }

    /// A color brought nearer to black or to white, as `shade` and `tint` do.
    pub fn shaded(&self, c: Color, k: f64) -> Color {
        [gamma(linear(c[0]) * k), gamma(linear(c[1]) * k), gamma(linear(c[2]) * k), c[3]]
    }

    pub fn tinted(&self, c: Color, k: f64) -> Color {
        let to = |v: f64| gamma(linear(v) * k + 1. - k);
        [to(c[0]), to(c[1]), to(c[2]), c[3]]
    }

    pub fn named(&self, name: &str) -> Option<Color> {
        self.colors.get(self.map.get(name).map_or(name, String::as_str)).copied()
    }

    /// The font a name stands for (`+mj-lt` is the theme's for headings).
    pub fn font(&self, name: &str) -> String {
        match name {
            n if n.starts_with("+mj") => self.major.clone(),
            n if n.starts_with("+mn") => self.minor.clone(),
            n => n.to_string(),
        }
    }

    /// The color in `el` (or `el` itself), lightened, darkened and made
    /// see-through as it says. `own` is what a style's placeholder stands for.
    pub fn color(&self, el: &El, own: Option<Color>) -> Option<Color> {
        let c = if COLORS.contains(&el.name.as_str()) { el } else { el.kids.iter().find(|k| COLORS.contains(&k.name.as_str()))? };
        let val = c.get("val").unwrap_or("");
        let mut out = match c.name.as_str() {
            "srgbClr" => hex(val)?,
            "sysClr" => c.get("lastClr").and_then(hex).unwrap_or(if val == "window" { [255., 255., 255., 1.] } else { [0., 0., 0., 1.] }),
            "schemeClr" if val == "phClr" => own?,
            "schemeClr" => self.named(val)?,
            "scrgbClr" => {
                let part = |k: &str| gamma(c.num(k).unwrap_or(0.) / 1e5);
                [part("r"), part("g"), part("b"), 1.]
            }
            "hslClr" => of_hsl(c.num("hue")? / 21_600_000., c.num("sat")? / 1e5, c.num("lum")? / 1e5, 1.),
            _ => preset(val)?,
        };
        for how in &c.kids {
            let k = how.num("val").unwrap_or(0.) / 1e5;
            let each = |out: Color, f: &dyn Fn(f64) -> f64| [gamma(f(linear(out[0]))), gamma(f(linear(out[1]))), gamma(f(linear(out[2]))), out[3]];
            let (h, s, l) = hsl(out);
            out = match how.name.as_str() {
                "lumMod" => of_hsl(h, s, l * k, out[3]),
                "lumOff" => of_hsl(h, s, l + k, out[3]),
                "satMod" => of_hsl(h, s * k, l, out[3]),
                "satOff" => of_hsl(h, s + k, l, out[3]),
                "hueOff" => of_hsl(h + how.num("val").unwrap_or(0.) / 21_600_000., s, l, out[3]),
                "shade" => each(out, &|v| v * k),
                "tint" => each(out, &|v| v * k + 1. - k),
                "alpha" => [out[0], out[1], out[2], k],
                "alphaMod" => [out[0], out[1], out[2], out[3] * k],
                "alphaOff" => [out[0], out[1], out[2], out[3] + k],
                "inv" => [255. - out[0], 255. - out[1], 255. - out[2], out[3]],
                "gray" => {
                    let g = 0.299 * out[0] + 0.587 * out[1] + 0.114 * out[2];
                    [g, g, g, out[3]]
                }
                _ => out,
            };
        }
        Some(out)
    }
}

/// Width and height of a PNG or JPEG in pixels.
fn measured(b: &[u8]) -> Option<(u32, u32)> {
    let two = |i: usize| Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as u32);
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        return Some((two(16)? << 16 | two(18)?, two(20)? << 16 | two(22)?));
    }
    let mut at = 2;
    while b.starts_with(&[0xff, 0xd8]) && *b.get(at)? == 0xff {
        match *b.get(at + 1)? {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Some((two(at + 7)?, two(at + 5)?)),
            _ => at += 2 + two(at + 2)? as usize,
        }
    }
    None
}

fn preset(name: &str) -> Option<Color> {
    let full = name.replace("dk", "dark").replace("lt", "light").replace("med", "medium").to_ascii_lowercase();
    Some(match full.as_str() {
        "black" => [0., 0., 0., 1.],
        "white" => [255., 255., 255., 1.],
        "red" => [255., 0., 0., 1.],
        "green" => [0., 128., 0., 1.],
        "blue" => [0., 0., 255., 1.],
        "yellow" => [255., 255., 0., 1.],
        "gray" | "grey" => [128., 128., 128., 1.],
        "lightgray" => [211., 211., 211., 1.],
        "darkgray" => [169., 169., 169., 1.],
        "orange" => [255., 165., 0., 1.],
        "navy" | "darkblue" => [0., 0., 128., 1.],
        "darkgreen" => [0., 100., 0., 1.],
        "darkred" => [139., 0., 0., 1.],
        "cyan" | "aqua" => [0., 255., 255., 1.],
        "magenta" => [255., 0., 255., 1.],
        "purple" => [128., 0., 128., 1.],
        "teal" => [0., 128., 128., 1.],
        _ => return None,
    })
}

/// One part of a file being drawn: its theme, its links, what it lacks.
pub struct Look<'a> {
    pub zip: &'a Zip<'a>,
    pub theme: &'a Theme,
    pub said: &'a Said,
    pub links: &'a Links,
}

/// Where a group puts what is inside it.
#[derive(Clone, Copy)]
pub struct Frame {
    x: f64,
    y: f64,
    sx: f64,
    sy: f64,
}

pub const WHOLE: Frame = Frame { x: 0., y: 0., sx: 1., sy: 1. };

impl Frame {
    /// The frame of a group inside this one.
    pub fn group(&self, xfrm: Option<&El>) -> Frame {
        let pair = |name: &str, a: &str, b: &str| xfrm.and_then(|x| x.child(name)).map(|e| (e.num(a).unwrap_or(0.), e.num(b).unwrap_or(0.)));
        let (Some(off), Some(ext), Some(from), Some(size)) = (pair("off", "x", "y"), pair("ext", "cx", "cy"), pair("chOff", "x", "y"), pair("chExt", "cx", "cy")) else { return *self };
        let (fx, fy) = (if size.0 > 0. { ext.0 / size.0 } else { 1. }, if size.1 > 0. { ext.1 / size.1 } else { 1. });
        Frame { x: self.x + self.sx * (off.0 - from.0 * fx), y: self.y + self.sy * (off.1 - from.1 * fy), sx: self.sx * fx, sy: self.sy * fy }
    }

    /// The place of a shape in pixels.
    pub fn place(&self, xfrm: &El) -> Option<Place> {
        let (off, ext) = (xfrm.child("off")?, xfrm.child("ext")?);
        let (x, y, w, h) = (off.num("x")?, off.num("y")?, ext.num("cx")?.abs(), ext.num("cy")?.abs());
        Some(Place {
            x: px(self.x + x * self.sx),
            y: px(self.y + y * self.sy),
            w: px(w * self.sx.abs()),
            h: px(h * self.sy.abs()),
            turn: xfrm.num("rot").unwrap_or(0.) / 60_000.,
            flip: (xfrm.on("flipH").unwrap_or(false), xfrm.on("flipV").unwrap_or(false)),
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub turn: f64,
    pub flip: (bool, bool),
}

impl Place {
    pub fn boxed(&self, inner: &str) -> String {
        let turn = if self.turn != 0. { format!("transform:rotate({:.2}deg);", self.turn) } else { String::new() };
        format!("<div class=s style=\"left:{:.2}px;top:{:.2}px;width:{:.2}px;height:{:.2}px;{turn}\">{inner}</div>", self.x, self.y, self.w, self.h)
    }
}

impl Look<'_> {
    /// A picture of the file as an address that holds it.
    pub fn data(&self, part: &str) -> Option<String> {
        let bytes = self.zip.read(part)?;
        let kind = match &bytes[..] {
            [0x89, b'P', b'N', b'G', ..] => "png",
            [0xff, 0xd8, ..] => "jpeg",
            [b'G', b'I', b'F', ..] => "gif",
            [b'B', b'M', ..] => "bmp",
            [b'R', b'I', b'F', b'F', ..] => "webp",
            b if String::from_utf8_lossy(&b[..b.len().min(600)]).contains("<svg") => "svg+xml",
            _ => {
                let kind = part.rsplit('.').next().unwrap_or("").to_ascii_uppercase();
                self.said.miss(format!("pictures in the {kind} format (left out)"));
                return None;
            }
        };
        Some(format!("data:image/{kind};base64,{}", base64(&bytes)))
    }

    /// What `parent` (a shape, a background, a cell) is filled with, as CSS;
    /// "none" for one that says it has no fill.
    pub fn fill(&self, parent: &El, own: Option<Color>) -> Option<String> {
        let f = if FILLS.contains(&parent.name.as_str()) { parent } else { parent.kids.iter().find(|k| FILLS.contains(&k.name.as_str()))? };
        match f.name.as_str() {
            "noFill" => Some("none".into()),
            "solidFill" => self.theme.color(f, own).map(css),
            "gradFill" => {
                let mut stops: Vec<(f64, String)> = f.child("gsLst")?.children("gs").filter_map(|g| Some((g.num("pos").unwrap_or(0.) / 1000., css(self.theme.color(g, own)?)))).collect();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                if stops.len() < 2 {
                    return stops.pop().map(|s| s.1);
                }
                let list = stops.iter().map(|(at, c)| format!("{c} {at:.1}%")).collect::<Vec<_>>().join(",");
                Some(match (f.child("lin"), f.child("path")) {
                    (None, Some(p)) => {
                        let c = p.child("fillToRect");
                        let mid = |a: &str, b: &str| {
                            let (from, to) = (c.and_then(|c| c.num(a)).unwrap_or(0.), 1e5 - c.and_then(|c| c.num(b)).unwrap_or(0.));
                            (from + to.max(from)) / 2000.
                        };
                        format!("radial-gradient(farthest-corner at {:.0}% {:.0}%,{list})", mid("l", "r"), mid("t", "b"))
                    }
                    (lin, _) => format!("linear-gradient({:.1}deg,{list})", lin.and_then(|l| l.num("ang")).unwrap_or(0.) / 60_000. + 90.),
                })
            }
            "pattFill" => {
                let (a, b) = (f.child("fgClr").and_then(|c| self.theme.color(c, own))?, f.child("bgClr").and_then(|c| self.theme.color(c, own)).unwrap_or([255., 255., 255., 1.]));
                Some(format!("repeating-linear-gradient(45deg,{0} 0 1.5px,{1} 1.5px 6px)", css(a), css(b)))
            }
            "blipFill" => {
                let part = f.child("blip").and_then(|b| b.get("r:embed")).and_then(|id| self.links.to(id))?;
                let how = if f.child("tile").is_some() { "0 0 repeat" } else { "center/100% 100% no-repeat" };
                let data = self.data(part)?;
                let steps = self.recoloring(f.child("blip"), own);
                let size = if steps.is_empty() { None } else { self.zip.read(part).and_then(|b| measured(&b)) };
                Some(match size {
                    // The picture in a drawing that changes its colors.
                    Some((w, h)) => format!("url(data:image/svg+xml;base64,{}) {how}", base64(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w}\" height=\"{h}\"><filter id=\"f\" x=\"0\" y=\"0\" width=\"1\" height=\"1\" color-interpolation-filters=\"sRGB\">{steps}</filter><image width=\"{w}\" height=\"{h}\" filter=\"url(#f)\" xlink:href=\"{data}\"/></svg>").as_bytes())),
                    None => format!("url({data}) {how}"),
                })
            }
            _ => None,
        }
    }

    /// The fill, line or background a theme keeps under a number.
    fn kept(&self, list: &str, at: f64) -> Option<&El> {
        if at < 1. {
            return None;
        }
        self.theme.formats.child(list)?.kids.iter().filter(|k| !k.name.is_empty()).nth(at as usize - 1)
    }

    /// The fill a style refers to.
    pub fn styled_fill(&self, reference: &El) -> Option<String> {
        let (at, own) = (reference.num("idx")?, self.theme.color(reference, None));
        let (list, at) = if at > 1000. { ("bgFillStyleLst", at - 1000.) } else { ("fillStyleLst", at) };
        if at < 1. {
            return None;
        }
        // Its pictures are the theme's, not those of the part being drawn.
        let theme = Look { links: &self.theme.links, zip: self.zip, theme: self.theme, said: self.said };
        self.kept(list, at).and_then(|f| theme.fill(f, own)).or(own.map(css))
    }

    /// Color, width and dashes of a line.
    pub fn line(&self, ln: Option<&El>, reference: Option<&El>) -> Option<(String, f64, String)> {
        let from = reference.filter(|r| r.num("idx").unwrap_or(0.) >= 1.);
        let own = from.and_then(|r| self.theme.color(r, None));
        let kept = from.and_then(|r| self.kept("lnStyleLst", r.num("idx")?));
        let color = match ln.and_then(|l| l.kids.iter().find(|k| FILLS.contains(&k.name.as_str()))) {
            Some(f) if f.name == "noFill" => return None,
            Some(f) => self.theme.color(f, own).or_else(|| f.find("gs").and_then(|g| self.theme.color(g, own))),
            None => own,
        }?;
        let width = px(ln.and_then(|l| l.num("w")).or(kept.and_then(|k| k.num("w"))).unwrap_or(9525.)).max(0.5);
        let dash = |list: &[f64]| list.iter().map(|d| format!("{:.1}", d * width)).collect::<Vec<_>>().join(" ");
        let dashes = match ln.and_then(|l| l.child("prstDash")).and_then(|d| d.get("val")).unwrap_or("solid") {
            "dot" | "sysDot" => dash(&[1., 1.5]),
            "dash" | "sysDash" => dash(&[4., 3.]),
            "lgDash" => dash(&[8., 3.]),
            "dashDot" | "sysDashDot" => dash(&[4., 3., 1., 3.]),
            "lgDashDot" | "lgDashDotDot" | "sysDashDotDot" => dash(&[8., 3., 1., 3.]),
            _ => String::new(),
        };
        Some((css(color), width, dashes))
    }

    /// The outer shadow, as a CSS filter.
    fn shadow(&self, props: Option<&El>, reference: Option<&El>) -> Option<String> {
        let own = reference.and_then(|r| self.theme.color(r, None));
        let effects = match props.and_then(|p| p.child("effectLst")) {
            Some(e) => e,
            None => self.kept("effectStyleLst", reference?.num("idx")?)?.child("effectLst")?,
        };
        let s = effects.child("outerShdw")?;
        let (d, a) = (px(s.num("dist").unwrap_or(0.)), (s.num("dir").unwrap_or(0.) / 60_000.).to_radians());
        let c = self.theme.color(s, own).unwrap_or([0., 0., 0., 0.4]);
        Some(format!("filter:drop-shadow({:.1}px {:.1}px {:.1}px {});", d * a.cos(), d * a.sin(), px(s.num("blurRad").unwrap_or(0.)) / 2., css(c)))
    }

    /// A shape with its fill, line and shadow, and `text` in it. `props` are
    /// the properties of the shape and of those it takes after.
    pub fn shape(&self, props: &[&El], style: Option<&El>, at: Place, text: impl FnOnce([f64; 4]) -> String) -> String {
        let geometry = props.iter().find(|p| p.child("prstGeom").is_some() || p.child("custGeom").is_some()).copied();
        let o = outline(geometry, at.w, at.h);
        if !o.known {
            self.said.miss("some shapes (drawn as plain boxes)");
        }
        let refer = |name: &str| style.and_then(|s| s.child(name));
        let fill = props.iter().find_map(|p| self.fill(p, None)).or_else(|| refer("fillRef").and_then(|r| self.styled_fill(r))).filter(|f| f != "none" && !o.open);
        let ln = props.iter().find_map(|p| p.child("ln"));
        let line = self.line(ln, refer("lnRef"));
        let mut inner = String::new();
        if fill.is_some() || line.is_some() {
            let flip = if at.flip.0 || at.flip.1 { format!("transform:scale({},{});", if at.flip.0 { -1 } else { 1 }, if at.flip.1 { -1 } else { 1 }) } else { String::new() };
            inner += &format!("<div class=g style=\"{flip}{}\">", self.shadow(props.iter().find(|p| p.child("effectLst").is_some()).copied(), refer("effectRef")).unwrap_or_default());
            if let Some(f) = fill {
                inner += &format!("<div class=g style=\"clip-path:path('{}');background:{f}\"></div>", o.path);
            }
            if let Some((color, width, dashes)) = line {
                let mut ends = String::new();
                let mut marks = String::new();
                for (end, name) in [("headEnd", "start"), ("tailEnd", "end")] {
                    let kind = ln.and_then(|l| l.child(end)).and_then(|e| e.get("type")).unwrap_or("none");
                    if kind == "none" || !o.open {
                        continue;
                    }
                    let id = self.said.id();
                    let form = match kind {
                        "oval" => "<circle cx=5 cy=5 r=4 />".to_string(),
                        "diamond" => "<path d=\"M5 1L9 5L5 9L1 5Z\"/>".into(),
                        "arrow" => format!("<path d=\"M1 1L9 5L1 9\" fill=none stroke=\"{color}\" stroke-width=1.6 />"),
                        _ => "<path d=\"M0 1L9 5L0 9Z\"/>".into(),
                    };
                    ends += &format!("<marker id={id} viewBox=\"0 0 10 10\" refX={} refY=5 markerWidth=4 markerHeight=4 orient=auto-start-reverse fill=\"{color}\">{form}</marker>", if kind == "oval" || kind == "diamond" { 5 } else { 8 });
                    marks += &format!(" marker-{name}=\"url(#{id})\"");
                }
                let dash = if dashes.is_empty() { String::new() } else { format!(" stroke-dasharray=\"{dashes}\"") };
                inner += &format!("<svg class=g><defs>{ends}</defs><path d=\"{}\" fill=none stroke=\"{color}\" stroke-width={width:.2}{dash}{marks} /></svg>", o.path);
            }
            inner += "</div>";
        }
        inner += &text(o.inset);
        at.boxed(&inner)
    }

    /// What a file does to the colors of a picture, as the steps of a filter.
    fn recoloring(&self, blip: Option<&El>, own: Option<Color>) -> String {
        let Some(b) = blip else { return String::new() };
        let grey = "<feColorMatrix values=\"0.299 0.587 0.114 0 0 0.299 0.587 0.114 0 0 0.299 0.587 0.114 0 0 0 0 0 1 0\"/>";
        let table = |rows: [String; 3]| format!("<feComponentTransfer>{}</feComponentTransfer>", ["R", "G", "B"].iter().zip(rows).map(|(c, t)| format!("<feFunc{c} type=\"table\" tableValues=\"{t}\"/>")).collect::<String>());
        let mut steps = String::new();
        for how in &b.kids {
            match how.name.as_str() {
                "duotone" => {
                    let ends: Vec<Color> = how.kids.iter().filter(|k| COLORS.contains(&k.name.as_str())).filter_map(|k| self.theme.color(k, own)).collect();
                    if let [a, z] = ends[..] {
                        steps += grey;
                        steps += &table([0, 1, 2].map(|i| format!("{:.3} {:.3}", a[i] / 255., z[i] / 255.)));
                    }
                }
                "grayscl" => steps += grey,
                "biLevel" => {
                    let at = how.num("thresh").unwrap_or(5e4) / 1e5;
                    steps += grey;
                    steps += &table([0, 1, 2].map(|_| (0..=20).map(|i| if i as f64 / 20. >= at { "1" } else { "0" }).collect::<Vec<_>>().join(" ")));
                }
                "lum" => {
                    let (more, apart) = (how.num("bright").unwrap_or(0.) / 1e5, how.num("contrast").unwrap_or(0.) / 1e5);
                    let k = if apart >= 0. { 1. / (1. - apart).max(0.01) } else { 1. + apart };
                    steps += &format!("<feComponentTransfer>{}</feComponentTransfer>", ["R", "G", "B"].map(|c| format!("<feFunc{c} type=\"linear\" slope=\"{k:.3}\" intercept=\"{:.3}\"/>", 0.5 - 0.5 * k + more)).concat());
                }
                "clrChange" => self.said.miss("a color a picture shows as see-through"),
                _ => {}
            }
        }
        steps
    }

    /// The same as a filter in the page, and the style that calls for it.
    fn recolored(&self, blip: Option<&El>) -> (String, String) {
        let steps = self.recoloring(blip, None);
        if steps.is_empty() {
            return Default::default();
        }
        let id = self.said.id();
        (format!("<svg width=0 height=0 style=\"position:absolute\"><filter id={id} color-interpolation-filters=sRGB>{steps}</filter></svg>"), format!("filter:url(#{id});"))
    }

    /// A picture in its place, cut as the file says. `after` are the
    /// properties of the shapes it takes after, `style` what it refers to.
    pub fn picture(&self, pic: &El, after: &[&El], style: Option<&El>, at: Place) -> String {
        let fill = pic.child("blipFill");
        let blip = fill.and_then(|f| f.child("blip"));
        let part = blip.and_then(|b| b.get("r:embed")).and_then(|id| self.links.to(id));
        let props: Vec<&El> = pic.child("spPr").into_iter().chain(after.iter().copied()).collect();
        let refer = |name: &str| style.and_then(|s| s.child(name));
        let o = outline(props.iter().find(|p| p.child("prstGeom").is_some() || p.child("custGeom").is_some()).copied(), at.w, at.h);
        let Some(data) = part.and_then(|p| self.data(p)) else {
            if part.is_none() {
                self.said.miss("pictures that are not in the file, only linked (left out)");
            }
            return at.boxed("<div class=\"g gone\">picture</div>");
        };
        let cut = |k: &str| fill.and_then(|f| f.child("srcRect")).and_then(|r| r.num(k)).unwrap_or(0.) / 1e5;
        let (l, t, r, b) = (cut("l"), cut("t"), cut("r"), cut("b"));
        let (w, h) = (100. / (1. - l - r).max(0.01), 100. / (1. - t - b).max(0.01));
        let faint = blip.and_then(|b| b.child("alphaModFix")).and_then(|a| a.num("amt")).map(|a| format!("opacity:{:.2};", a / 1e5)).unwrap_or_default();
        let flip = if at.flip.0 || at.flip.1 { format!("transform:scale({},{});", if at.flip.0 { -1 } else { 1 }, if at.flip.1 { -1 } else { 1 }) } else { String::new() };
        let (filter, recolor) = self.recolored(blip);
        let under = props.iter().find_map(|p| self.fill(p, None)).filter(|f| f != "none").map(|f| format!("background:{f};")).unwrap_or_default();
        let mut inner = format!(
            "{filter}<div class=g style=\"{flip}{}\"><div class=g style=\"{under}overflow:hidden;clip-path:path('{}')\"><img style=\"position:absolute;{recolor}{faint}width:{w:.2}%;height:{h:.2}%;left:{:.2}%;top:{:.2}%\" src=\"{data}\"></div>",
            self.shadow(props.iter().find(|p| p.child("effectLst").is_some()).copied(), refer("effectRef")).unwrap_or_default(),
            o.path,
            -l * w,
            -t * h
        );
        if let Some((color, width, _)) = self.line(props.iter().find_map(|p| p.child("ln")), refer("lnRef")) {
            inner += &format!("<svg class=g><path d=\"{}\" fill=none stroke=\"{color}\" stroke-width={width:.2} /></svg>", o.path);
        }
        at.boxed(&(inner + "</div>"))
    }

    /// The place of something that is not drawn, with its name in it.
    pub fn stand_in(&self, at: Place, what: &str) -> String {
        at.boxed(&format!("<div class=\"g gone\">{}</div>", html(what)))
    }
}

/// Text of a font, with those that take the same room where it is missing.
pub fn font(said: &Said, name: &str) -> String {
    let name: String = name.chars().filter(|c| !"'\"\\;<>{}&".contains(*c)).collect();
    if name.is_empty() {
        return "sans-serif".into();
    }
    said.fonts.borrow_mut().insert(name.clone());
    let low = name.to_ascii_lowercase();
    let next = match low.as_str() {
        "calibri" => "Carlito,'as Calibri',sans-serif",
        "calibri light" => "Calibri,Carlito,'as Calibri',sans-serif",
        "cambria" => "Caladea,'as Cambria',serif",
        "arial" | "helvetica" | "helvetica neue" => "Arial,'Liberation Sans',Arimo,Helvetica,sans-serif",
        "arial narrow" => "'Liberation Sans Narrow','as narrow',sans-serif",
        "times new roman" | "times" => "'Liberation Serif',Tinos,Times,serif",
        "courier new" | "courier" => "'Liberation Mono',Cousine,monospace",
        l if ["mono", "consolas", "courier", "code", "menlo", "typewriter", "console"].iter().any(|k| l.contains(k)) => "'Liberation Mono',monospace",
        l if ["serif", "garamond", "georgia", "times", "roman", "baskerville", "book", "palatino", "bodoni", "didot", "century schoolbook", "caslon", "minion", "constantia", "rockwell", "playfair", "merriweather", "lora", "antiqua"].iter().any(|k| l.contains(k)) && !l.contains("sans") && !l.contains("bookshelf") => "'Liberation Serif',Georgia,serif",
        _ => "Carlito,'Liberation Sans',Arial,sans-serif",
    };
    format!("'{name}',{next}")
}

/// Lines of text one over another: how high one is, in sizes of the font.
pub fn line_height(font: &str) -> f64 {
    match font.to_ascii_lowercase().as_str() {
        "arial" | "helvetica" | "times new roman" | "times" => 1.15,
        "cambria" | "consolas" | "trebuchet ms" => 1.17,
        "georgia" | "courier new" | "garamond" => 1.13,
        "segoe ui" => 1.33,
        "aptos" | "aptos display" => 1.28,
        _ => 1.22,
    }
}

/// A sign kept by its place in a symbol font, as the sign it looks like.
pub fn symbol(text: &str, font: &str) -> String {
    let font = font.to_ascii_lowercase();
    text.chars()
        .map(|c| {
            let code = if (0xf000..0xf100).contains(&(c as u32)) { c as u32 - 0xf000 } else { c as u32 };
            let private = code != c as u32;
            if !private && !font.contains("wingdings") && !font.contains("symbol") && !font.contains("webdings") {
                return c;
            }
            match (font.contains("wingdings"), code) {
                (true, 0xa7) => '▪',
                (true, 0xd8) => '➢',
                (true, 0xfc) => '✓',
                (true, 0xfb) => '✗',
                (true, 0xfe) => '☑',
                (true, 0xa8) | (true, 0x6f) => '☐',
                (true, 0x71) => '❑',
                (true, 0x76) => '❖',
                (true, 0xe0) | (true, 0xe8) => '➔',
                (true, 0x6c) | (true, 0x9f) => '●',
                (true, 0x6e) => '■',
                (true, 0x75) => '◆',
                (true, 0x4a) => '☺',
                (_, 0xb7) => '•',
                (_, 0xa7) => '▪',
                (_, 0xd8) => '➢',
                (_, 0xae) => '→',
                (_, 0xb0) => '°',
                (_, 0xb1) => '±',
                (_, 0xb3) => '≥',
                (_, 0xa3) => '≤',
                (_, 0x6f) => 'o',
                (_, 0x2d) => '–',
                _ if private => '•',
                _ => c,
            }
        })
        .collect()
}

/// The n-th label of a list, counted from one.
pub fn count_as(n: usize, how: &str) -> String {
    let letters = |n: usize| {
        let n = n.max(1) - 1;
        ((b'a' + (n % 26) as u8) as char).to_string().repeat(n / 26 + 1)
    };
    let roman = |mut n: usize| {
        let mut out = String::new();
        for (v, s) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
            while n >= v && out.len() < 40 {
                out += s;
                n -= v;
            }
        }
        out
    };
    match how {
        "lowerLetter" | "alphaLc" => letters(n),
        "upperLetter" | "alphaUc" => letters(n).to_uppercase(),
        "lowerRoman" | "romanLc" => roman(n),
        "upperRoman" | "romanUc" => roman(n).to_uppercase(),
        "decimalZero" => format!("{n:02}"),
        "ordinal" => format!("{n}{}", match (n % 100, n % 10) { (11..=13, _) => "th", (_, 1) => "st", (_, 2) => "nd", (_, 3) => "rd", _ => "th" }),
        "none" => String::new(),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_follow_the_theme_and_what_is_done_to_them() {
        let theme = El::parse(r#"<theme><themeElements><clrScheme><dk1><sysClr val="windowText" lastClr="101010"/></dk1><accent1><srgbClr val="4472C4"/></accent1></clrScheme></themeElements></theme>"#);
        let t = Theme::new(Some(&theme), None);
        let of = |x: &str| t.color(&El::parse(x), None).map(css);
        assert_eq!(of(r#"<solidFill><schemeClr val="tx1"/></solidFill>"#).as_deref(), Some("#101010"));
        // 40% lighter, as the color menu of Office gives it.
        assert_eq!(of(r#"<schemeClr val="accent1"><lumMod val="60000"/><lumOff val="40000"/></schemeClr>"#).as_deref(), Some("#8faadc"));
        assert_eq!(of(r#"<srgbClr val="FF0000"><alpha val="50000"/></srgbClr>"#).as_deref(), Some("rgba(255,0,0,0.500)"));
        assert_eq!(of("<solidFill/>"), None);
    }

    #[test]
    fn a_group_moves_and_scales_what_is_in_it() {
        let g = El::parse(r#"<xfrm><off x="952500" y="0"/><ext cx="1905000" cy="952500"/><chOff x="0" y="0"/><chExt cx="952500" cy="952500"/></xfrm>"#);
        let s = El::parse(r#"<xfrm rot="5400000"><off x="95250" y="95250"/><ext cx="95250" cy="95250"/></xfrm>"#);
        let p = WHOLE.group(Some(&g)).place(&s).unwrap();
        assert_eq!((p.x, p.y, p.w, p.h, p.turn), (120., 10., 20., 10., 90.));
    }

    #[test]
    fn lists_count_in_every_way() {
        assert_eq!((count_as(4, "lowerRoman"), count_as(28, "upperLetter"), count_as(3, "decimal"), count_as(12, "ordinal")), ("iv".into(), "BB".into(), "3".into(), "12th".into()));
        assert_eq!((symbol("\u{f0b7}", "Symbol"), symbol("§", "Wingdings"), symbol("§", "Arial")), ("•".into(), "▪".into(), "§".into()));
    }
}
