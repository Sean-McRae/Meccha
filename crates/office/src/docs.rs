//! Written documents as pages. The text is laid out as one long strip as
//! wide as its column; `layout.js` then cuts the strip where pages end.

use crate::look::{count_as, css, font, hex, lighter, line_height, px, symbol, Color, Frame, Look, Place, Said, Theme, WHOLE};
use crate::words::framed;
use crate::xml::{html, El};
use crate::zip::{Links, Zip};
use crate::{chart, Drawing};
use std::cell::RefCell;
use std::collections::HashMap;

/// Pixels of a length in twentieths of a point.
fn tw(v: f64) -> f64 {
    v / 15.
}

#[derive(Clone, Default, PartialEq)]
struct Line {
    width: f64,
    how: &'static str,
    color: Option<Color>,
    space: f64,
}

impl Line {
    fn css(&self) -> String {
        if self.how == "none" { "none".into() } else { format!("{:.2}px {} {}", self.width, self.how, css(self.color.unwrap_or([0., 0., 0., 1.]))) }
    }
}

/// How a paragraph stands.
#[derive(Clone, Default)]
struct Para {
    style: String,
    align: String,
    before: f64,
    after: f64,
    line: Option<(f64, String)>,
    left: f64,
    right: f64,
    first: f64,
    keep_next: bool,
    keep_lines: bool,
    page_before: bool,
    single_lines: bool,
    close: bool,
    shade: Option<Color>,
    borders: [Option<Line>; 4],
    tabs: Vec<(f64, String, String)>,
    list: Option<(String, usize)>,
    rtl: bool,
}

/// How letters look.
#[derive(Clone, Default)]
struct Run {
    size: f64,
    font: String,
    bold: bool,
    italic: bool,
    under: Option<String>,
    struck: bool,
    color: Option<Color>,
    marked: Option<Color>,
    caps: bool,
    small: bool,
    raised: i8,
    apart: f64,
    hidden: bool,
    lift: f64,
}

/// The paper of a section and the room for text on it.
#[derive(Clone, Default)]
struct Paper {
    w: f64,
    h: f64,
    top: f64,
    right: f64,
    bottom: f64,
    left: f64,
    head: f64,
    foot: f64,
    columns: usize,
    gap: f64,
}

impl Paper {
    fn of(sect: Option<&El>) -> Paper {
        let n = |el: &str, k: &str, usual: f64| tw(sect.and_then(|s| s.child(el)).and_then(|e| e.num(k)).unwrap_or(usual));
        let cols = sect.and_then(|s| s.child("cols"));
        Paper {
            w: n("pgSz", "w:w", 12240.).max(48.),
            h: n("pgSz", "w:h", 15840.).max(48.),
            top: n("pgMar", "w:top", 1440.).abs(),
            right: n("pgMar", "w:right", 1440.),
            bottom: n("pgMar", "w:bottom", 1440.).abs(),
            left: n("pgMar", "w:left", 1440.) + n("pgMar", "w:gutter", 0.),
            head: n("pgMar", "w:header", 720.),
            foot: n("pgMar", "w:footer", 720.),
            columns: cols.and_then(|c| c.num("w:num")).unwrap_or(1.).clamp(1., 12.) as usize,
            gap: tw(cols.and_then(|c| c.num("w:space")).unwrap_or(720.)),
        }
    }

    fn column(&self) -> f64 {
        let all = self.w - self.left - self.right;
        ((all - self.gap * (self.columns - 1) as f64) / self.columns as f64).max(24.)
    }
}

struct Doc<'a> {
    /// Of the page being written: width and height, whole and inside its margins.
    sheet: std::cell::Cell<[f64; 4]>,
    zip: &'a Zip<'a>,
    theme: Theme,
    said: &'a Said,
    styles: HashMap<String, El>,
    usual_paragraph: Option<String>,
    usual_table: Option<String>,
    defaults: El,
    numbering: El,
    newer: bool,
    /// Whether the space after a paragraph and that before the next add up;
    /// otherwise the larger one counts.
    sums: bool,
    notes: RefCell<Vec<(String, String)>>,
    counts: RefCell<HashMap<String, [usize; 9]>>,
}

/// Where the walk through a part is.
struct Walk<'a> {
    links: &'a Links,
    column: f64,
    /// Space after the last paragraph, and its style.
    last: (f64, String),
    /// Fields that are open: their order, whether their text has begun, and
    /// whether that text is one of ours.
    fields: Vec<(String, bool, bool)>,
    table: Vec<El>,
    /// The last paragraph ended with a page break: nothing of it is left on
    /// the page that begins.
    fresh: bool,
}

pub fn draw(zip: &Zip) -> Result<Drawing, String> {
    let main = zip.links("").of("officeDocument").filter(|p| zip.has(p)).unwrap_or("word/document.xml").to_string();
    let root = zip.tree(&main).ok_or("word/document.xml is missing")?;
    let body = root.child("body").ok_or("the document has no body")?;
    let links = zip.links(&main);
    let tree = |kind: &str| links.of(kind).and_then(|p| zip.tree(p)).unwrap_or_default();
    let styles = tree("styles");
    let settings = tree("settings");
    let said = Said::default();
    let usual = |kind: &str| styles.children("style").find(|s| s.get("w:type") == Some(kind) && s.on("w:default") == Some(true)).and_then(|s| s.get("w:styleId")).map(str::to_string);
    let theme_el = links.of("theme").and_then(|p| zip.tree(p));
    let mut theme = Theme::new(theme_el.as_ref(), None);
    theme.links = links.of("theme").map(|p| zip.links(p)).unwrap_or_default();
    let doc = Doc {
        sheet: Default::default(),
        zip,
        theme,
        said: &said,
        usual_paragraph: usual("paragraph"),
        usual_table: usual("table"),
        defaults: styles.child("docDefaults").cloned().unwrap_or_default(),
        styles: styles.children("style").filter_map(|s| Some((s.get("w:styleId")?.to_string(), s.clone()))).collect(),
        numbering: tree("numbering"),
        newer: settings.find("compat").is_some_and(|c| c.children("compatSetting").any(|s| s.get("w:name") == Some("compatibilityMode") && s.num("w:val").unwrap_or(0.) >= 15.)),
        sums: settings.find("doNotUseHTMLParagraphAutoSpacing").is_some_and(|e| e.on("w:val") != Some(false)),
        notes: RefCell::default(),
        counts: RefCell::default(),
    };
    let even = settings.child("evenAndOddHeaders").is_some_and(|e| e.on("w:val") != Some(false));

    // The sections: what stands in them and the paper it stands on.
    let mut parts: Vec<(Vec<&El>, Option<&El>)> = vec![(Vec::new(), None)];
    for k in &body.kids {
        if k.name == "sectPr" {
            parts.last_mut().unwrap().1 = Some(k);
            continue;
        }
        parts.last_mut().unwrap().0.push(k);
        if let Some(s) = k.at("pPr/sectPr").filter(|_| k.name == "p") {
            parts.last_mut().unwrap().1 = Some(s);
            parts.push((Vec::new(), None));
        }
    }
    if parts.len() > 1 && parts.last().unwrap().0.is_empty() {
        parts.pop();
    }
    let mut out = String::new();
    let mut rims: HashMap<String, String> = HashMap::new();
    for (kids, sect) in &parts {
        let paper = Paper::of(*sect);
        doc.sheet.set([paper.w, paper.h, paper.w - paper.left - paper.right, paper.h - paper.top - paper.bottom]);
        let mut walk = Walk { links: &links, column: paper.column(), last: (0., String::new()), fields: Vec::new(), table: Vec::new(), fresh: false };
        let flow = doc.blocks(kids.iter().copied(), &mut walk);
        // A section without a header of its own goes on with the last one.
        for r in sect.iter().flat_map(|s| s.kids.iter()).filter(|k| matches!(k.name.as_str(), "headerReference" | "footerReference")) {
            let Some(part) = r.get("r:id").and_then(|id| links.to(id)) else { continue };
            let Some(tree) = zip.tree(part) else { continue };
            let own = zip.links(part);
            let mut walk = Walk { links: &own, column: paper.w - paper.left - paper.right, last: (0., String::new()), fields: Vec::new(), table: Vec::new(), fresh: false };
            let key = format!("{}-{}", if r.name == "headerReference" { "head" } else { "foot" }, r.get("w:type").unwrap_or("default"));
            rims.insert(key, doc.blocks(tree.kids.iter(), &mut walk));
        }
        let title = sect.and_then(|s| s.child("titlePg")).is_some_and(|t| t.on("w:val") != Some(false));
        let count = sect.and_then(|s| s.child("pgNumType"));
        let start = sect.and_then(|s| s.child("type")).and_then(|t| t.get("w:val")).unwrap_or("nextPage");
        let wide = paper.w - paper.left - paper.right;
        let mut keys: Vec<&String> = rims.keys().collect();
        keys.sort();
        out += &format!(
            "<div class=sec data-p=\"{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{},{:.2}\" data-start={start} data-title={} data-even={} data-from=\"{}\" data-as=\"{}\"><div class=flow style=\"width:{:.2}px\">{flow}</div>{}</div>",
            paper.w,
            paper.h,
            paper.top,
            paper.right,
            paper.bottom,
            paper.left,
            paper.head,
            paper.foot,
            paper.columns,
            paper.gap,
            title as u8,
            even as u8,
            count.and_then(|c| c.get("w:start")).unwrap_or(""),
            count.and_then(|c| c.get("w:fmt")).map(html).unwrap_or_default(),
            paper.column(),
            keys.iter().map(|k| format!("<div class=\"flow hd\" data-k=\"{k}\" style=\"width:{wide:.2}px\">{}</div>", rims[*k])).collect::<String>()
        );
    }
    let notes = tree("footnotes");
    let ends = tree("endnotes");
    let mut under = String::new();
    let last = Paper::of(parts.last().and_then(|p| p.1));
    let listed = doc.notes.borrow().clone();
    for (kind, id) in &listed {
        let (from, part) = if kind == "footnote" { (&notes, links.of("footnotes")) } else { (&ends, links.of("endnotes")) };
        let Some(note) = from.children(kind).find(|n| n.get("w:id") == Some(id)) else { continue };
        let own = part.map(|p| zip.links(p)).unwrap_or_default();
        let mut walk = Walk { links: &own, column: last.w - last.left - last.right, last: (0., String::new()), fields: Vec::new(), table: Vec::new(), fresh: false };
        under += &format!("<div class=\"flow note\" data-id=\"{}-{}\" style=\"width:{:.2}px\">{}</div>", kind, html(id), last.w - last.left - last.right, doc.blocks(note.kids.iter(), &mut walk));
    }
    if links.of("comments").is_some_and(|p| zip.tree(p).is_some_and(|t| t.child("comment").is_some())) {
        said.miss("comments");
    }
    Ok(Drawing::new(format!("<div id=doc>{out}{under}</div>"), said))
}

impl<'a> Doc<'a> {
    fn look<'b>(&'b self, links: &'b Links) -> Look<'b> {
        Look { zip: self.zip, theme: &self.theme, said: self.said, links }
    }

    /// A style and those it builds on, the farthest first.
    fn chain(&self, id: Option<&str>) -> Vec<&El> {
        let mut out = Vec::new();
        let mut at = id.and_then(|i| self.styles.get(i));
        while let Some(s) = at.filter(|_| out.len() < 20) {
            out.push(s);
            at = s.child("basedOn").and_then(|b| b.get("w:val")).and_then(|i| self.styles.get(i));
        }
        out.reverse();
        out
    }

    /// A color as Word writes it: itself, or one of the theme's.
    fn color(&self, el: &El, plain: &str, theme: &str) -> Option<Color> {
        if let Some(name) = el.get(&format!("w:{theme}")) {
            let name = match name { "text1" | "dark1" => "dk1", "background1" | "light1" => "lt1", "text2" | "dark2" => "dk2", "background2" | "light2" => "lt2", "hyperlink" => "hlink", "followedHyperlink" => "folHlink", n => n };
            if let Some(mut c) = self.theme.colors.get(name).copied() {
                let part = |k: &str| el.get(&format!("w:{}{k}", theme.trim_end_matches("Color"))).and_then(|v| u8::from_str_radix(v, 16).ok()).map(|v| v as f64 / 255.);
                if let Some(t) = part("Tint") {
                    c = lighter(c, |l| l * t + 1. - t);
                }
                if let Some(s) = part("Shade") {
                    c = lighter(c, |l| l * s);
                }
                return Some(c);
            }
        }
        el.get(&format!("w:{plain}")).filter(|v| *v != "auto").and_then(hex)
    }

    fn line(&self, b: &El) -> Line {
        let how = match b.get("w:val").unwrap_or("none") {
            "nil" | "none" => "none",
            "double" | "triple" | "thinThickSmallGap" | "thickThinSmallGap" => "double",
            "dotted" => "dotted",
            "dashed" | "dashSmallGap" | "dotDash" | "dotDotDash" => "dashed",
            _ => "solid",
        };
        let width = b.num("w:sz").unwrap_or(4.) / 6.;
        Line { width: if how == "double" { (width * 3.).max(3.) } else { width.max(0.7) }, how, color: self.color(b, "color", "themeColor"), space: b.num("w:space").unwrap_or(0.) * 4. / 3. }
    }

    fn shade(&self, el: Option<&El>) -> Option<Color> {
        let s = el?;
        match s.get("w:val") {
            Some("solid") => self.color(s, "color", "themeColor"),
            _ => self.color(s, "fill", "themeFill"),
        }
    }

    fn para(&self, p: &mut Para, el: &El) {
        let flag = |k: &str, was: bool| el.child(k).map_or(was, |e| e.on("w:val") != Some(false));
        if let Some(j) = el.child("jc").and_then(|j| j.get("w:val")) {
            p.align = j.into();
        }
        if let Some(s) = el.child("spacing") {
            let auto = |k: &str| s.on(k) == Some(true);
            p.before = if auto("w:beforeAutospacing") { 18.7 } else { s.num("w:before").map_or(p.before, tw) };
            p.after = if auto("w:afterAutospacing") { 18.7 } else { s.num("w:after").map_or(p.after, tw) };
            if let Some(l) = s.num("w:line") {
                p.line = Some((l, s.get("w:lineRule").unwrap_or("auto").into()));
            }
        }
        if let Some(i) = el.child("ind") {
            p.left = i.num("w:left").or(i.num("w:start")).map_or(p.left, tw);
            p.right = i.num("w:right").or(i.num("w:end")).map_or(p.right, tw);
            p.first = i.num("w:hanging").map(|h| -tw(h)).or(i.num("w:firstLine").map(tw)).unwrap_or(p.first);
        }
        p.keep_next = flag("keepNext", p.keep_next);
        p.keep_lines = flag("keepLines", p.keep_lines);
        p.page_before = flag("pageBreakBefore", p.page_before);
        p.single_lines = el.child("widowControl").map_or(p.single_lines, |e| e.on("w:val") == Some(false));
        p.close = flag("contextualSpacing", p.close);
        p.rtl = flag("bidi", p.rtl);
        if el.child("shd").is_some() {
            p.shade = self.shade(el.child("shd"));
        }
        if let Some(b) = el.child("pBdr") {
            for (i, side) in ["left", "top", "right", "bottom"].iter().enumerate() {
                if let Some(e) = b.child(side) {
                    p.borders[i] = Some(self.line(e)).filter(|l| l.how != "none");
                }
            }
        }
        for t in el.child("tabs").into_iter().flat_map(|t| t.children("tab")) {
            let Some(at) = t.num("w:pos").map(tw) else { continue };
            p.tabs.retain(|x| (x.0 - at).abs() > 0.5);
            if t.get("w:val") != Some("clear") {
                p.tabs.push((at, t.get("w:val").unwrap_or("left").into(), t.get("w:leader").unwrap_or("").into()));
            }
        }
        if let Some(n) = el.child("numPr") {
            let was = p.list.take().unwrap_or_default();
            let id = n.child("numId").and_then(|i| i.get("w:val")).map_or(was.0, str::to_string);
            let level = n.child("ilvl").and_then(|i| i.num("w:val")).map_or(was.1, |l| l.clamp(0., 8.) as usize);
            p.list = (!id.is_empty()).then_some((id, level));
        }
    }

    fn run(&self, r: &mut Run, el: &El) {
        let flag = |k: &str, was: bool| el.child(k).map_or(was, |e| e.on("w:val") != Some(false));
        r.bold = flag("b", r.bold);
        r.italic = flag("i", r.italic);
        r.struck = flag("strike", r.struck) || flag("dstrike", false);
        r.caps = flag("caps", r.caps);
        r.small = flag("smallCaps", r.small);
        r.hidden = flag("vanish", r.hidden);
        r.size = el.child("sz").and_then(|s| s.num("w:val")).map_or(r.size, |s| s / 2.);
        if let Some(f) = el.child("rFonts") {
            let own = match f.get("w:asciiTheme").or(f.get("w:hAnsiTheme")) {
                Some(t) if t.starts_with("major") => Some(self.theme.major.clone()),
                Some(_) => Some(self.theme.minor.clone()),
                None => f.get("w:ascii").or(f.get("w:hAnsi")).map(str::to_string),
            };
            r.font = own.unwrap_or(std::mem::take(&mut r.font));
        }
        if let Some(u) = el.child("u") {
            r.under = u.get("w:val").filter(|v| *v != "none").map(|v| match v { "double" => "double", "dotted" | "dottedHeavy" => "dotted", "wave" | "wavyHeavy" => "wavy", v if v.contains("ash") => "dashed", _ => "solid" }.to_string());
        }
        if let Some(c) = el.child("color") {
            r.color = self.color(c, "val", "themeColor");
        }
        if let Some(h) = el.child("highlight").and_then(|h| h.get("w:val")) {
            r.marked = match h { "yellow" => hex("FFFF00"), "green" => hex("00FF00"), "cyan" => hex("00FFFF"), "magenta" => hex("FF00FF"), "blue" => hex("0000FF"), "red" => hex("FF0000"), "darkBlue" => hex("000080"), "darkCyan" => hex("008080"), "darkGreen" => hex("008000"), "darkMagenta" => hex("800080"), "darkRed" => hex("800000"), "darkYellow" => hex("808000"), "darkGray" => hex("808080"), "lightGray" => hex("C0C0C0"), "black" => hex("000000"), _ => None };
        } else if el.child("shd").is_some() {
            r.marked = self.shade(el.child("shd"));
        }
        if let Some(v) = el.child("vertAlign").and_then(|v| v.get("w:val")) {
            r.raised = match v { "superscript" => 1, "subscript" => -1, _ => 0 };
        }
        r.apart = el.child("spacing").and_then(|s| s.num("w:val")).map_or(r.apart, tw);
        r.lift = el.child("position").and_then(|s| s.num("w:val")).map_or(r.lift, |v| v / 2.);
    }

    fn run_css(&self, r: &Run) -> String {
        let size = if r.size > 0. { r.size } else { 10. } * if r.raised != 0 { 0.66 } else { 1. };
        let name = if r.font.is_empty() { "Times New Roman" } else { &r.font };
        let mut s = format!("font-size:{size:.2}pt;font-family:{}", font(self.said, name));
        if let Some(c) = r.color {
            s += &format!(";color:{}", css(c));
        } else if r.marked.is_some_and(|c| c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11 < 110.) {
            s += ";color:#fff";
        }
        if r.bold {
            s += ";font-weight:700";
        }
        if r.italic {
            s += ";font-style:italic";
        }
        let lines = [r.under.as_ref().map(|u| format!("underline {u}")), r.struck.then(|| "line-through".to_string())];
        if let Some(l) = lines.into_iter().flatten().next() {
            s += &format!(";text-decoration:{l}");
        }
        if let Some(c) = r.marked {
            s += &format!(";background:{}", css(c));
        }
        if r.caps {
            s += ";text-transform:uppercase";
        }
        if r.small {
            s += ";font-variant:small-caps";
        }
        if r.raised != 0 || r.lift != 0. {
            s += &format!(";position:relative;top:{:.2}pt", match r.raised { 1 => -0.5 * size, -1 => 0.2 * size, _ => -r.lift });
        }
        if r.apart != 0. {
            s += &format!(";letter-spacing:{:.2}px", r.apart);
        }
        s
    }

    fn blocks<'e>(&self, kids: impl Iterator<Item = &'e El>, walk: &mut Walk) -> String {
        let mut out = String::new();
        for k in kids {
            match k.name.as_str() {
                "p" => out += &self.paragraph(k, walk),
                "tbl" => {
                    out += &self.table(k, walk);
                    walk.last = (0., String::new());
                }
                "sdt" => out += &k.child("sdtContent").map(|c| self.blocks(c.kids.iter(), walk)).unwrap_or_default(),
                "ins" | "moveTo" | "customXml" | "smartTag" => out += &self.blocks(k.kids.iter(), walk),
                "altChunk" => self.said.miss("text kept in another file inside this one"),
                _ => {}
            }
        }
        out
    }

    /// The looks a paragraph starts from: the document's, its table's, its
    /// style's, its list's, its own.
    fn styled(&self, p: &El, walk: &Walk) -> (Para, Run) {
        let own = p.child("pPr");
        let id = own.and_then(|o| o.child("pStyle")).and_then(|s| s.get("w:val")).or(self.usual_paragraph.as_deref());
        let chain = self.chain(id);
        // A list the paragraph itself is put in says where it stands; one its
        // style names leaves that to the style.
        let mut lists = Para::default();
        for e in chain.iter().filter_map(|s| s.child("pPr")).chain(own) {
            self.para(&mut lists, e);
        }
        let level = lists.list.as_ref().and_then(|(id, l)| self.level(id, *l)).and_then(|(l, _)| l.child("pPr"));
        let direct = own.is_some_and(|o| o.child("numPr").is_some());
        let paras = self.defaults.at("pPrDefault/pPr").into_iter().chain(walk.table.iter().filter_map(|t| t.child("pPr"))).chain(level.filter(|_| !direct)).chain(chain.iter().filter_map(|s| s.child("pPr"))).chain(level.filter(|_| direct)).chain(own);
        let runs = self.defaults.at("rPrDefault/rPr").into_iter().chain(walk.table.iter().filter_map(|t| t.child("rPr"))).chain(chain.iter().filter_map(|s| s.child("rPr")));
        let (mut para, mut run) = (Para { style: id.unwrap_or("").into(), ..Para::default() }, Run::default());
        paras.for_each(|e| self.para(&mut para, e));
        runs.for_each(|e| self.run(&mut run, e));
        (para, run)
    }

    /// A level of a list, and the kind of list it is of.
    fn level(&self, id: &str, level: usize) -> Option<(&El, &str)> {
        let num = self.numbering.children("num").find(|n| n.get("w:numId") == Some(id))?;
        let kind = num.child("abstractNumId")?.get("w:val")?;
        let over = num.children("lvlOverride").find(|o| o.num("w:ilvl") == Some(level as f64)).and_then(|o| o.child("lvl"));
        let of = |kind: &str| self.numbering.children("abstractNum").find(|a| a.get("w:abstractNumId") == Some(kind));
        let mut list = of(kind)?;
        if let Some(link) = list.child("numStyleLink").and_then(|l| l.get("w:val")) {
            // The levels are kept with the style it names.
            list = self.numbering.children("abstractNum").find(|a| a.child("styleLink").and_then(|l| l.get("w:val")) == Some(link)).unwrap_or(list);
        }
        Some((over.or_else(|| list.children("lvl").find(|l| l.num("w:ilvl") == Some(level as f64)))?, kind))
    }

    /// The label of the next point of a list.
    fn label(&self, id: &str, level: usize) -> Option<(String, &El)> {
        let (l, kind) = self.level(id, level)?;
        let mut all = self.counts.borrow_mut();
        let num = self.numbering.children("num").find(|n| n.get("w:numId") == Some(id))?;
        let restart = num.children("lvlOverride").find(|o| o.num("w:ilvl") == Some(level as f64)).and_then(|o| o.child("startOverride")).and_then(|s| s.num("w:val"));
        // A list that starts over counts for itself.
        let key = if restart.is_some() { format!("n{id}") } else { kind.to_string() };
        let counts = all.entry(key).or_insert([0; 9]);
        let start = |n: usize| self.level(id, n).and_then(|(l, _)| l.child("start")).and_then(|s| s.num("w:val")).unwrap_or(1.) as usize;
        counts[level] = if counts[level] == 0 { restart.map_or_else(|| start(level), |r| r as usize) } else { counts[level] + 1 };
        counts[level + 1..].iter_mut().for_each(|c| *c = 0);
        let how = |n: usize| self.level(id, n).and_then(|(l, _)| l.child("numFmt")).and_then(|f| f.get("w:val")).unwrap_or("decimal").to_string();
        let mut text = l.child("lvlText").and_then(|t| t.get("w:val")).unwrap_or("").to_string();
        if how(level) == "bullet" {
            let face = l.at("rPr/rFonts").and_then(|f| f.get("w:ascii")).unwrap_or("");
            return Some((if text == "o" && face.contains("Courier") { "○".into() } else { symbol(&text, face) }, l));
        }
        let law = l.child("isLgl").is_some();
        for n in 0..9 {
            if text.contains(&format!("%{}", n + 1)) {
                let c = if counts[n] == 0 { start(n) } else { counts[n] };
                let how = if law { "decimal".to_string() } else { how(n) };
                text = text.replace(&format!("%{}", n + 1), &count_as(c, &how));
            }
        }
        Some((text, l))
    }

    fn paragraph(&self, p: &El, walk: &mut Walk) -> String {
        let (para, run) = self.styled(p, walk);
        let mut label = String::new();
        let mut stops = para.tabs.clone();
        if let Some((id, level)) = para.list.as_ref().filter(|(id, _)| id != "0") {
            if let Some((text, l)) = self.label(id, *level) {
                let mut r = run.clone();
                if let Some(e) = p.at("pPr/rPr") {
                    self.run(&mut r, e);
                }
                if let Some(e) = l.child("rPr") {
                    // The sign was already read from its font.
                    let was = r.font.clone();
                    self.run(&mut r, e);
                    if l.child("numFmt").and_then(|f| f.get("w:val")) == Some("bullet") {
                        r.font = was;
                    }
                }
                r.under = None;
                let after = match l.child("suff").and_then(|s| s.get("w:val")) { Some("space") => " ", Some("nothing") => "", _ => "<i class=t></i>" };
                label = format!("<span style=\"{}\">{}</span>{after}", self.run_css(&r), html(&text));
            }
        }
        let mut state = Letters { large: 0., face: String::new() };
        let inner = self.inline(&p.kids, &run, walk, &mut state);
        let mut mark = run.clone();
        if let Some(e) = p.at("pPr/rPr") {
            self.run(&mut mark, e);
        }
        if mark.hidden && inner.is_empty() {
            return String::new();
        }
        let size = if state.large > 0. { state.large } else { mark.size.max(1.) };
        let face = if state.face.is_empty() { mark.font.clone() } else { state.face };
        let high = match &para.line {
            Some((v, how)) if how == "exact" => format!("{:.2}pt", v / 20.),
            Some((v, how)) if how == "atLeast" => if v / 20. > size * line_height(&face) { format!("{:.2}pt", v / 20.) } else { "normal".into() },
            Some((v, _)) if (v / 240. - 1.).abs() > 0.005 => format!("{:.3}", v / 240. * line_height(&face)),
            _ => "normal".into(),
        };
        let near = para.close && walk.last.1 == para.style;
        let (after, before) = if near { (0., 0.) } else { (walk.last.0, para.before) };
        let above = if self.sums { after + before } else { after.max(before) };
        let fresh = std::mem::replace(&mut walk.fresh, inner.trim_end_matches("</span>").ends_with("<i class=pb></i>"));
        walk.last = if walk.fresh { (0., String::new()) } else { (para.after, para.style.clone()) };
        let mut css_ = format!("margin:{above:.2}px {:.2}px 0 {:.2}px;text-indent:{:.2}px;font-size:{size:.2}pt;font-family:{};line-height:{high}", para.right, para.left, para.first, font(self.said, if face.is_empty() { "Times New Roman" } else { &face }));
        css_ += match para.align.as_str() { "center" => ";text-align:center", "right" | "end" => ";text-align:right", "both" | "distribute" => ";text-align:justify", _ => "" };
        if para.rtl {
            css_ += ";direction:rtl";
        }
        if let Some(c) = para.shade {
            css_ += &format!(";background:{}", css(c));
        }
        for (i, side) in ["left", "top", "right", "bottom"].iter().enumerate() {
            if let Some(l) = &para.borders[i] {
                css_ += &format!(";border-{side}:{};padding-{side}:{:.1}px", l.css(), l.space);
            }
        }
        let mut class = "p".to_string();
        for (on, name) in [(para.keep_next, " kn"), (para.keep_lines, " kl"), (para.page_before && !fresh, " pbb"), (para.single_lines, " wo")] {
            if on {
                class += name;
            }
        }
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        let tabs = if label.contains("class=t") || inner.contains("class=t>") {
            let hang = if para.first < 0. { para.left } else { 0. };
            format!(" data-d=48 data-i={hang:.2} data-t=\"{}\"", stops.iter().map(|(at, how, fill)| format!("{at:.2}:{}:{}", html(how), html(fill))).collect::<Vec<_>>().join(","))
        } else {
            String::new()
        };
        format!("<div class=\"{class}\"{tabs} style=\"{css_}\">{label}{}</div>", if state.large == 0. && label.is_empty() && !inner.contains("class=in ") { "&#8203;".to_string() + &inner } else { inner })
    }

    /// What stands in a paragraph.
    fn inline(&self, kids: &[El], base: &Run, walk: &mut Walk, state: &mut Letters) -> String {
        let mut out = String::new();
        for k in kids {
            match k.name.as_str() {
                "r" => out += &self.letters(k, base, walk, state),
                "hyperlink" | "smartTag" | "customXml" | "moveTo" | "dir" | "bdo" => out += &self.inline(&k.kids, base, walk, state),
                "ins" => {
                    self.said.miss("who made which change (new text is green, taken out text is red and struck)");
                    out += &format!("<span class=new>{}</span>", self.inline(&k.kids, base, walk, state));
                }
                "del" | "moveFrom" => {
                    self.said.miss("who made which change (new text is green, taken out text is red and struck)");
                    let inner = self.inline(&k.kids, base, walk, state);
                    out += &format!("<span class=old>{inner}</span>");
                }
                "sdt" => out += &k.child("sdtContent").map(|c| self.inline(&c.kids, base, walk, state)).unwrap_or_default(),
                "fldSimple" => {
                    let order = k.get("w:instr").unwrap_or("").trim().to_uppercase();
                    out += &match ours(&order) {
                        Some(class) => format!("<span class={class} style=\"{}\">1</span>", self.run_css(&k.child("r").map(|r| self.of(r, base)).unwrap_or(base.clone()))),
                        None => self.inline(&k.kids, base, walk, state),
                    };
                }
                "oMath" | "oMathPara" => {
                    self.said.miss("formulas as they are set (their signs stand in one line)");
                    let mut r = base.clone();
                    r.font = "Cambria Math".into();
                    r.italic = true;
                    state.large = state.large.max(base.size);
                    out += &format!("<span style=\"{}\">{}</span>", self.run_css(&r), html(&k.words()));
                }
                _ => {}
            }
        }
        out
    }

    fn of(&self, r: &El, base: &Run) -> Run {
        let mut look = base.clone();
        if let Some(p) = r.child("rPr") {
            for s in self.chain(p.child("rStyle").and_then(|s| s.get("w:val"))) {
                if let Some(e) = s.child("rPr") {
                    self.run(&mut look, e);
                }
            }
            self.run(&mut look, p);
        }
        look
    }

    fn letters(&self, r: &El, base: &Run, walk: &mut Walk, state: &mut Letters) -> String {
        let mut look = self.of(r, base);
        // The links of a table of contents are not shown as such.
        if walk.fields.iter().any(|f| f.0.trim_start().starts_with("TOC")) && r.at("rPr/rStyle").is_some() && r.at("rPr/u").is_none() {
            look.under = base.under.clone();
        }
        let mut text = String::new();
        let mut aside = 0;
        for k in &r.kids {
            if k.name == "fldChar" {
                match k.get("w:fldCharType") {
                    Some("begin") => walk.fields.push((String::new(), false, false)),
                    Some("separate") => {
                        if let Some(f) = walk.fields.last_mut() {
                            f.1 = true;
                            if let Some(class) = ours(&f.0.trim().to_uppercase()) {
                                f.2 = true;
                                text += &format!("<span class={class}>1</span>");
                            }
                        }
                    }
                    Some("end") => {
                        if let Some(f) = walk.fields.pop().filter(|f| !f.1) {
                            match ours(&f.0.trim().to_uppercase()) {
                                Some(class) => text += &format!("<span class={class}>1</span>"),
                                None if !["XE", "TC", "TA", "RD", "SEQ", "SET", "PRIVATE"].iter().any(|k| f.0.trim().to_uppercase().starts_with(k)) => self.said.miss("fields the file keeps no text for, such as a table of contents nobody has filled yet (a word processor fills them)"),
                                None => {}
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if k.name == "instrText" {
                if k.words().trim_start().starts_with("STYLEREF") {
                    self.said.miss("titles at the edge of a page that follow its headings (the text last saved stands there)");
                }
                if let Some(f) = walk.fields.last_mut() {
                    f.0 += &k.words();
                }
                continue;
            }
            if walk.fields.iter().any(|f| !f.1 || f.2) || look.hidden {
                continue;
            }
            match k.name.as_str() {
                "t" | "delText" => {
                    let t = k.words();
                    text += &html(&if look.font.contains("ymbol") || look.font.contains("ingdings") { symbol(&t, &look.font) } else { t }).replace('\n', " ").replace('\t', " ");
                }
                "tab" => text += "<i class=t></i>",
                "ptab" => text += &format!("<i class=t data-to={}></i>", k.get("w:alignment").map(html).unwrap_or_default()),
                "br" => {
                    let sign = match k.get("w:type") { Some("page") => "<i class=pb></i>", Some("column") => "<i class=\"pb cb\"></i>", _ => "<br>" };
                    aside += if sign == "<br>" { 0 } else { sign.len() };
                    text += sign;
                }
                "cr" => text += "<br>",
                "noBreakHyphen" => text += "&#8209;",
                "softHyphen" => text += "&shy;",
                "sym" => {
                    let c = k.get("w:char").and_then(|c| u32::from_str_radix(c, 16).ok()).and_then(char::from_u32).unwrap_or('•');
                    text += &html(&symbol(&c.to_string(), k.get("w:font").unwrap_or("Symbol")));
                }
                "footnoteReference" | "endnoteReference" => {
                    let kind = k.name.trim_end_matches("Reference").to_string();
                    let id = k.get("w:id").unwrap_or("").to_string();
                    let mut notes = self.notes.borrow_mut();
                    notes.push((kind.clone(), id.clone()));
                    let n = notes.iter().filter(|n| n.0 == kind).count();
                    text += &format!("<i class=nr data-id=\"{kind}-{}\"></i>{}", html(&id), if kind == "endnote" { count_as(n, "lowerRoman") } else { n.to_string() });
                }
                "footnoteRef" | "endnoteRef" => text += "<span class=nn></span>",
                "drawing" | "pict" | "object" => {
                    let drawn = if k.name == "drawing" { self.drawing(k, walk) } else { self.older(k, walk) };
                    aside += if drawn.starts_with("<i class=an") { drawn.len() } else { 0 };
                    text += &drawn;
                }
                _ => {}
            }
        }
        if text.is_empty() {
            return text;
        }
        // What only hangs on the text takes no room in its line.
        if text.len() > aside && text.chars().any(|c| !c.is_whitespace()) {
            state.large = state.large.max(look.size);
            state.face = look.font.clone();
        }
        format!("<span style=\"{}\">{text}</span>", self.run_css(&look))
    }

    /// Something drawn: in the line of the text, beside it, or on its own.
    fn drawing(&self, d: &El, walk: &mut Walk) -> String {
        let Some(k) = d.kids.iter().find(|k| k.name == "inline" || k.name == "anchor") else { return String::new() };
        let Some((w, h)) = k.child("extent").and_then(|e| Some((px(e.num("cx")?), px(e.num("cy")?)))) else { return String::new() };
        // A size may be a share of the page or of what is inside its margins.
        let share = |axis: &str, part: &str, page: f64, inside: f64| {
            let s = k.child(axis)?;
            let of = match s.get("relativeFrom")? {
                "page" => page,
                "margin" => inside,
                _ => return None,
            };
            s.child(part)?.words().trim().parse::<f64>().ok().filter(|p| *p > 0.).map(|p| of * p / 100_000.)
        };
        let [page_w, page_h, inside_w, inside_h] = self.sheet.get();
        let (w, h) = (share("sizeRelH", "pctWidth", page_w, inside_w).unwrap_or(w), share("sizeRelV", "pctHeight", page_h, inside_h).unwrap_or(h));
        if k.child("docPr").and_then(|p| p.on("hidden")) == Some(true) {
            return String::new();
        }
        let Some(data) = k.at("graphic/graphicData") else { return String::new() };
        let links = walk.links;
        let inner = data.kids.iter().filter(|e| !e.name.is_empty()).map(|e| self.graphic(e, Place { w, h, ..Place::default() }, links, true)).collect::<String>();
        if k.name == "inline" {
            return format!("<span class=in style=\"width:{w:.2}px;height:{h:.2}px\">{inner}</span>");
        }
        let far = |a: &str| px(k.num(a).unwrap_or(0.));
        let at = |axis: &str| {
            let p = k.child(axis);
            let number = |name: &str| p.and_then(|p| p.child(name)).and_then(|o| o.words().trim().parse::<f64>().ok());
            // A length, or a share of what it is measured from.
            let share = number("pctPosHOffset").or(number("pctPosVOffset")).map(|v| format!("{:.3}%", v / 1000.));
            let v = share.or(number("posOffset").map(|v| format!("{:.2}", px(v)))).unwrap_or_default();
            (p.and_then(|p| p.get("relativeFrom")).unwrap_or("column").to_string(), v, p.and_then(|p| p.child("align")).map(|a| a.words().trim().to_string()).unwrap_or_default())
        };
        let (hr, hv, ha) = at("positionH");
        let (vr, vv, va) = at("positionV");
        let round = k.kids.iter().find(|e| e.name.starts_with("wrap")).map_or("wrapNone", |e| e.name.as_str());
        // The text goes round it, or stands above and below only.
        let round = match round {
            "wrapNone" => String::new(),
            how => format!(" data-w=\"{}|{:.1}|{:.1}|{:.1}|{:.1}\"", if how == "wrapTopAndBottom" { "all" } else { "side" }, far("distL"), far("distT"), far("distR"), far("distB")),
        };
        let behind = k.on("behindDoc") == Some(true);
        format!("<i class=an{round} data-b={} data-h=\"{}|{}|{}\" data-v=\"{}|{}|{}\"><span class=s style=\"width:{w:.2}px;height:{h:.2}px;text-indent:0;line-height:normal\">{inner}</span></i>", behind as u8, html(&hr), hv, html(&ha), html(&vr), vv, html(&va))
    }

    /// One drawn thing in a frame. The outermost fills the frame it is given.
    fn graphic(&self, e: &El, at: Place, links: &Links, outer: bool) -> String {
        let look = self.look(links);
        let turned = |at: Place| {
            let x = e.at("spPr/xfrm");
            Place { turn: x.and_then(|x| x.num("rot")).unwrap_or(0.) / 60_000., flip: (x.and_then(|x| x.on("flipH")).unwrap_or(false), x.and_then(|x| x.on("flipV")).unwrap_or(false)), ..at }
        };
        let at = if outer { turned(at) } else { at };
        match e.name.as_str() {
            "pic" => look.picture(e, &[], None, at),
            "chart" => match e.get("r:id").and_then(|id| links.to(id)).and_then(|p| chart::draw(&look, p, at.w, at.h)) {
                Some(d) => at.boxed(&d),
                None => {
                    self.said.miss("some charts (their place is marked)");
                    look.stand_in(at, "chart")
                }
            },
            "wsp" | "sp" => {
                let props: Vec<&El> = e.child("spPr").into_iter().collect();
                look.shape(&props, e.child("style"), at, |inset| {
                    let bodies: Vec<&El> = e.child("bodyPr").into_iter().collect();
                    let mut walk = Walk { links, column: at.w - 19., last: (0., String::new()), fields: Vec::new(), table: Vec::new(), fresh: false };
                    let text = e.at("txbx/txbxContent").map(|t| self.blocks(t.kids.iter(), &mut walk)).unwrap_or_default();
                    if text.is_empty() { text } else { framed(&bodies, inset, &text) }
                })
            }
            "wgp" | "grpSp" | "wpc" => {
                let x = e.at("grpSpPr/xfrm");
                // Inside, places are counted from the corner of the group.
                let frame = WHOLE.group(x);
                let home = x.and_then(|x| WHOLE.place(x)).unwrap_or_default();
                let (kx, ky) = if outer && home.w > 0. && home.h > 0. { (at.w / home.w, at.h / home.h) } else { (1., 1.) };
                let list: String = e.kids.iter().filter(|k| matches!(k.name.as_str(), "wsp" | "pic" | "grpSp" | "graphicFrame")).map(|k| self.inside(k, &frame, home, (kx, ky), links)).collect();
                at.boxed(&list)
            }
            "relIds" => {
                self.said.miss("diagrams (their words are listed in their place)");
                let words = e.get("r:dm").and_then(|id| links.to(id)).and_then(|p| self.zip.tree(p)).map(|m| m.every("t").iter().map(|t| t.words()).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join(" · ")).unwrap_or_default();
                look.stand_in(at, &format!("diagram: {words}"))
            }
            _ => String::new(),
        }
    }

    fn inside(&self, k: &El, frame: &Frame, home: Place, (kx, ky): (f64, f64), links: &Links) -> String {
        let Some(p) = k.at("spPr/xfrm").or(k.at("grpSpPr/xfrm")).or(k.child("xfrm")).and_then(|x| frame.place(x)) else { return String::new() };
        let at = Place { x: (p.x - home.x) * kx, y: (p.y - home.y) * ky, w: p.w * kx, h: p.h * ky, ..p };
        if k.name == "graphicFrame" {
            return k.at("graphic/graphicData").map(|d| d.kids.iter().map(|e| self.graphic(e, at, links, false)).collect()).unwrap_or_default();
        }
        if k.name == "grpSp" {
            // A group in a group: its own frame, taken along by the outer one.
            let own = frame.group(k.at("grpSpPr/xfrm"));
            let list: String = k.kids.iter().filter(|k| matches!(k.name.as_str(), "wsp" | "pic" | "grpSp")).map(|c| self.inside(c, &own, Place { x: p.x, y: p.y, ..home }, (kx, ky), links)).collect();
            return at.boxed(&list);
        }
        self.graphic(k, at, links, false)
    }

    /// Pictures as older files keep them.
    fn older(&self, k: &El, walk: &Walk) -> String {
        let look = self.look(walk.links);
        let Some(shape) = k.kids.iter().find(|s| s.find("imagedata").is_some()) else {
            if k.find("textbox").is_some() || k.find("textpath").is_some() {
                self.said.miss("boxes of text in the form older files use (left out)");
            }
            return String::new();
        };
        let size = |name: &str| {
            let v = shape.get("style")?.split(';').find_map(|p| p.trim().strip_prefix(&format!("{name}:")))?.trim().to_string();
            let n: f64 = v.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()?;
            Some(if v.ends_with("in") { n * 96. } else if v.ends_with("px") { n } else { n * 4. / 3. })
        };
        let (Some(w), Some(h)) = (size("width"), size("height")) else { return String::new() };
        let data = shape.find("imagedata").and_then(|i| i.get("r:id")).and_then(|id| walk.links.to(id)).and_then(|p| look.data(p));
        let inner = data.map_or_else(|| "<div class=\"g gone\">picture</div>".to_string(), |d| format!("<img class=g src=\"{d}\">"));
        format!("<span class=in style=\"width:{w:.1}px;height:{h:.1}px\">{inner}</span>")
    }

    fn table(&self, t: &El, walk: &mut Walk) -> String {
        let props = t.child("tblPr");
        let id = props.and_then(|p| p.child("tblStyle")).and_then(|s| s.get("w:val")).or(self.usual_table.as_deref());
        let chain = self.chain(id);
        let looks: Vec<&El> = chain.iter().filter_map(|s| s.child("tblPr")).chain(props).collect();
        let last = |name: &str| looks.iter().rev().find_map(|l| l.child(name));
        let look = props.and_then(|p| p.child("tblLook"));
        let bits = look.and_then(|l| l.get("w:val")).and_then(|v| u32::from_str_radix(v, 16).ok()).unwrap_or(0x04a0);
        let has = |name: &str, bit: u32| look.and_then(|l| l.on(&format!("w:{name}"))).unwrap_or(bits & bit != 0);
        let (head, foot, first, end, across, down) = (has("firstRow", 0x20), has("lastRow", 0x40), has("firstColumn", 0x80), has("lastColumn", 0x100), !has("noHBand", 0x200), !has("noVBand", 0x400));
        let margin = |side: &str, other: &str, usual: f64| looks.iter().rev().find_map(|l| l.child("tblCellMar").and_then(|m| m.child(side).or(m.child(other)))).and_then(|m| m.num("w:w")).map_or(usual, tw);
        let pad = [margin("left", "start", 7.2), margin("top", "top", 0.), margin("right", "end", 7.2), margin("bottom", "bottom", 0.)];
        let border = |side: &str, other: &str| looks.iter().rev().find_map(|l| l.child("tblBorders").and_then(|b| b.child(side).or(b.child(other)))).map(|b| self.line(b));
        let around = [border("left", "start"), border("top", "top"), border("right", "end"), border("bottom", "bottom")];
        let (between_rows, between_cols) = (border("insideH", "insideH"), border("insideV", "insideV"));

        let rows: Vec<&El> = t.kids.iter().flat_map(|k| if k.name == "sdt" { k.child("sdtContent").map(|c| c.children("tr").collect::<Vec<_>>()).unwrap_or_default() } else if k.name == "tr" { vec![k] } else if k.name == "ins" { k.children("tr").collect() } else { Vec::new() }).collect();
        let cells_of = |r: &'_ El| -> Vec<El> { r.kids.iter().flat_map(|k| if k.name == "sdt" { k.child("sdtContent").map(|c| c.children("tc").cloned().collect::<Vec<_>>()).unwrap_or_default() } else if k.name == "tc" { vec![k.clone()] } else { Vec::new() }).collect() };
        let span = |c: &El| c.at("tcPr/gridSpan").and_then(|g| g.num("w:val")).unwrap_or(1.).clamp(1., 200.) as usize;
        let rows: Vec<(&El, Vec<El>)> = rows.iter().map(|r| (*r, cells_of(r))).collect();
        let mut widths: Vec<f64> = t.child("tblGrid").into_iter().flat_map(|g| g.children("gridCol")).map(|c| tw(c.num("w:w").unwrap_or(0.))).collect();
        let most = rows.iter().map(|(_, c)| c.iter().map(span).sum::<usize>()).max().unwrap_or(0);
        widths.resize(widths.len().max(most), 0.);
        // What the cells ask for goes before the grid.
        if let Some((_, cells)) = rows.iter().find(|(_, c)| c.len() == widths.len() && c.iter().all(|c| c.at("tcPr/tcW").is_some_and(|w| w.get("w:type") == Some("dxa") && w.num("w:w").unwrap_or(0.) > 0.))) {
            widths = cells.iter().map(|c| tw(c.at("tcPr/tcW").and_then(|w| w.num("w:w")).unwrap_or(0.))).collect();
        }
        let given: f64 = widths.iter().sum();
        let want = last("tblW").and_then(|w| {
            let n = w.num("w:w").filter(|n| *n > 0.)?;
            match w.get("w:type") { Some("pct") => Some(walk.column * if w.get("w:w").is_some_and(|v| v.ends_with('%')) { n / 100. } else { n / 5000. }), Some("dxa") => Some(tw(n)), _ => None }
        });
        let total = want.unwrap_or(if given > 1. { given } else { walk.column }).min(walk.column * 1.6);
        if given <= 1. {
            widths.iter_mut().for_each(|w| *w = total / most.max(1) as f64);
        } else {
            widths.iter_mut().for_each(|w| *w *= total / given);
        }
        let shift = match last("jc").and_then(|j| j.get("w:val")) {
            Some("center") => (walk.column - total) / 2.,
            Some("right" | "end") => walk.column - total,
            _ => last("tblInd").and_then(|i| i.num("w:w")).map_or(0., tw) - if self.newer { 0. } else { pad[0] },
        };
        let mut out = format!("<table class=tb style=\"width:{total:.1}px;margin:{:.1}px 0 0 {shift:.1}px\"><colgroup>{}</colgroup>", walk.last.0, widths.iter().map(|w| format!("<col style=\"width:{w:.2}px\">")).collect::<String>());
        let count = rows.len();
        for (i, (row, cells)) in rows.iter().enumerate() {
            let rp = row.child("trPr");
            let flag = |k: &str| rp.and_then(|p| p.child(k)).is_some_and(|e| e.on("w:val") != Some(false));
            let high = rp.and_then(|p| p.child("trHeight")).and_then(|h| h.num("w:val")).map_or(String::new(), |h| format!(" style=\"height:{:.1}px\"", tw(h)));
            out += &format!("<tr class=\"{}{}\"{high}>", if flag("tblHeader") { "th " } else { "" }, if flag("cantSplit") { "cs" } else { "" });
            let mut col = rp.and_then(|p| p.child("gridBefore")).and_then(|g| g.num("w:val")).unwrap_or(0.) as usize;
            if col > 0 {
                out += &format!("<td colspan={col}></td>");
            }
            for c in cells {
                let (from, n) = (col, span(c));
                col += n;
                let cp = c.child("tcPr");
                let merge = cp.and_then(|p| p.child("vMerge"));
                if merge.is_some_and(|m| m.get("w:val") != Some("restart")) {
                    continue;
                }
                // How many rows below go on with this cell.
                let mut deep = 1;
                if merge.is_some() {
                    for (_, below) in &rows[i + 1..] {
                        let mut at = 0;
                        let goes_on = below.iter().any(|b| {
                            let here = at == from;
                            at += span(b);
                            here && b.at("tcPr/vMerge").is_some_and(|m| m.get("w:val") != Some("restart"))
                        });
                        if !goes_on {
                            break;
                        }
                        deep += 1;
                    }
                }
                let mut kinds = vec![];
                let (r0, c0) = (head as usize, first as usize);
                if across && i >= r0 {
                    kinds.push(if (i - r0) % 2 == 0 { "band1Horz" } else { "band2Horz" });
                }
                if down && from >= c0 {
                    kinds.push(if (from - c0) % 2 == 0 { "band1Vert" } else { "band2Vert" });
                }
                if first && from == 0 {
                    kinds.push("firstCol");
                }
                if end && col >= widths.len() {
                    kinds.push("lastCol");
                }
                if head && i == 0 {
                    kinds.push("firstRow");
                }
                if foot && i + 1 == count {
                    kinds.push("lastRow");
                }
                let mut parts: Vec<El> = chain.iter().map(|s| (*s).clone()).collect();
                for k in &kinds {
                    parts.extend(chain.iter().flat_map(|s| s.children("tblStylePr")).filter(|p| p.get("w:type") == Some(k)).cloned());
                }
                let given: Vec<&El> = parts.iter().filter_map(|p| p.child("tcPr")).chain(cp).collect();
                let pick = |name: &str| given.iter().rev().find_map(|g| g.child(name));
                let edges = [("left", "start"), ("top", "top"), ("right", "end"), ("bottom", "bottom")].map(|(a, b)| given.iter().rev().find_map(|g| g.child("tcBorders").and_then(|x| x.child(a).or(x.child(b)))).map(|l| self.line(l)));
                let usual = [
                    if from == 0 { &around[0] } else { &between_cols },
                    if i == 0 { &around[1] } else { &between_rows },
                    if col >= widths.len() { &around[2] } else { &between_cols },
                    if i + deep >= count { &around[3] } else { &between_rows },
                ];
                let mut look = String::new();
                for (n, side) in ["left", "top", "right", "bottom"].iter().enumerate() {
                    if let Some(l) = edges[n].as_ref().or(usual[n].as_ref()) {
                        look += &format!("border-{side}:{};", l.css());
                    }
                }
                if let Some(c) = pick("shd").and_then(|s| self.shade(Some(s))) {
                    look += &format!("background:{};", css(c));
                }
                let mar = pick("tcMar");
                let side = |i: usize, a: &str, b: &str| mar.and_then(|m| m.child(a).or(m.child(b))).and_then(|m| m.num("w:w")).map_or(pad[i], tw);
                let pads = [side(1, "top", "top"), side(2, "right", "end"), side(3, "bottom", "bottom"), side(0, "left", "start")];
                look += &format!("padding:{:.1}px {:.1}px {:.1}px {:.1}px;", pads[0], pads[1], pads[2], pads[3]);
                look += match pick("vAlign").and_then(|v| v.get("w:val")) { Some("center") => "vertical-align:middle;", Some("bottom") => "vertical-align:bottom;", _ => "" };
                look += match pick("textDirection").and_then(|v| v.get("w:val")) { Some("btLr") => "writing-mode:vertical-rl;transform:rotate(180deg);", Some("tbRl") => "writing-mode:vertical-rl;", _ => "" };
                let wide: f64 = widths[from.min(widths.len())..col.min(widths.len())].iter().sum();
                let mut inner = Walk { links: walk.links, column: wide - pads[1] - pads[3], last: (0., String::new()), fields: std::mem::take(&mut walk.fields), table: parts, fresh: false };
                let text = self.blocks(c.kids.iter(), &mut inner);
                walk.fields = inner.fields;
                out += &format!("<td colspan={n} rowspan={deep} style=\"{look}\">{text}<div style=\"height:{:.1}px\"></div></td>", inner.last.0);
            }
            out += "</tr>";
        }
        out + "</table>"
    }
}

/// The largest letters of a paragraph and their font, which make its lines.
struct Letters {
    large: f64,
    face: String,
}

/// A field that says where the page is: it is filled when pages are known.
fn ours(order: &str) -> Option<&'static str> {
    match order.split_whitespace().next() {
        Some("PAGE") => Some("pn"),
        Some("NUMPAGES" | "SECTIONPAGES") => Some("np"),
        _ => None,
    }
}
