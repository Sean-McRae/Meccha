//! Sheets as pages: the cells as a spreadsheet shows them on the screen, with
//! the letters of the columns and the numbers of the rows.

use crate::look::{css, font, hex, lighter, px, Color, Look, Place, Said, Theme, WHOLE};
use crate::words::{framed, paragraphs, Style};
use crate::xml::{html, El};
use crate::zip::{Links, Zip};
use crate::{chart, number, Drawing};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How wide and high one page of a sheet gets, in pixels.
const PAGE: (f64, f64) = (1500., 1100.);
/// The rim with the letters and numbers.
const RIM: (f64, f64) = (44., 20.);
const LAST: (usize, usize) = (1 << 20, 1 << 14);

/// A sheet of the book and the pages it takes.
pub struct Sheet {
    pub name: String,
    pub hidden: bool,
    grid: Grid,
    pub pages: Vec<Part>,
}

/// The rows and columns one page shows, from the first to before the last.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    rows: (usize, usize),
    cols: (usize, usize),
}

struct Cell {
    style: usize,
    kind: String,
    value: String,
    formula: Option<String>,
    own: Option<El>,
}

#[derive(Default)]
struct Grid {
    root: El,
    links: Links,
    rows: BTreeMap<usize, BTreeMap<usize, Cell>>,
    high: HashMap<usize, (f64, usize)>,
    /// First and last column, width, style.
    wide: Vec<(usize, usize, f64, usize)>,
    usual: (f64, f64),
    merged: Vec<(usize, usize, usize, usize)>,
}

/// "BC12" as row and column from nothing.
fn place(cell: &str) -> Option<(usize, usize)> {
    let cell = cell.replace('$', "");
    let split = cell.find(|c: char| c.is_ascii_digit())?;
    let col = cell[..split].bytes().try_fold(0usize, |n, c| c.is_ascii_alphabetic().then(|| (n * 26 + (c.to_ascii_uppercase() - b'A') as usize + 1).min(LAST.1 * 2)))?;
    let row: usize = cell[split..].parse().ok()?;
    Some((row.checked_sub(1)?.min(LAST.0), col.checked_sub(1)?.min(LAST.1)))
}

/// "A1:C4" as first row, first column, last row, last column.
fn area(text: &str) -> Option<(usize, usize, usize, usize)> {
    let (a, b) = text.split_once(':').unwrap_or((text, text));
    let (a, b) = (place(a)?, place(b)?);
    Some((a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)))
}

pub fn letters(mut col: usize) -> String {
    let mut out = String::new();
    loop {
        out.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            return out;
        }
        col = col / 26 - 1;
    }
}

impl Grid {
    fn read(root: El, links: Links, digit: f64) -> Grid {
        let mut g = Grid::default();
        let usual = root.child("sheetFormatPr");
        let set = |k: &str| usual.and_then(|f| f.num(k));
        g.usual = (set("defaultRowHeight").unwrap_or(15.) * 4. / 3., set("defaultColWidth").map_or(64. * digit / 7., |w| (w * digit).round()));
        for c in root.child("cols").into_iter().flat_map(|c| c.children("col")) {
            let (Some(a), Some(b)) = (c.num("min"), c.num("max")) else { continue };
            let w = if c.on("hidden") == Some(true) { 0. } else { c.num("width").map_or(g.usual.1, |w| (w * digit).round()) };
            g.wide.push((a.max(1.) as usize - 1, b.max(1.) as usize - 1, w, c.num("style").unwrap_or(0.) as usize));
        }
        let mut next = 0;
        for r in root.child("sheetData").into_iter().flat_map(|d| d.children("row")) {
            let row = r.num("r").map_or(next, |n| (n.max(1.) as usize - 1).min(LAST.0));
            next = row + 1;
            let high = if r.on("hidden") == Some(true) { Some(0.) } else { r.num("ht").map(|h| h * 4. / 3.) };
            let style = if r.on("customFormat") == Some(true) { r.num("s").unwrap_or(0.) as usize } else { 0 };
            if high.is_some() || style > 0 {
                g.high.insert(row, (high.unwrap_or(-1.), style));
            }
            let mut col = 0;
            for c in r.children("c") {
                let at = c.get("r").and_then(place).map_or(col, |p| p.1);
                col = at + 1;
                let text = |n: &str| c.child(n).map(El::words);
                g.rows.entry(row).or_default().insert(at, Cell { style: c.num("s").unwrap_or(0.) as usize, kind: c.get("t").unwrap_or("n").into(), value: text("v").unwrap_or_default(), formula: c.child("f").map(El::words), own: c.child("is").cloned() });
            }
        }
        g.merged = root.child("mergeCells").into_iter().flat_map(|m| m.children("mergeCell")).filter_map(|m| area(m.get("ref")?)).collect();
        g.links = links;
        g.root = root;
        g
    }

    fn width(&self, col: usize) -> f64 {
        self.wide.iter().find(|w| w.0 <= col && col <= w.1).map_or(self.usual.1, |w| w.2)
    }

    fn height(&self, row: usize) -> f64 {
        self.high.get(&row).map(|h| h.0).filter(|h| *h >= 0.).unwrap_or(self.usual.0)
    }

    fn left(&self, from: usize, to: usize) -> f64 {
        (from..to).map(|c| self.width(c)).sum()
    }

    fn top(&self, from: usize, to: usize) -> f64 {
        (from..to).map(|r| self.height(r)).sum()
    }

    fn anchors(&self, zip: &Zip) -> Option<(El, Links)> {
        let part = self.root.child("drawing").and_then(|d| d.get("r:id")).and_then(|id| self.links.to(id))?;
        Some((zip.tree(part)?, zip.links(part)))
    }

    /// Where the sheet ends: the last row and column with something in them.
    fn end(&self, zip: &Zip, book: &Book) -> (usize, usize) {
        let (mut rows, mut cols) = (0, 0);
        for (r, cells) in &self.rows {
            for (c, cell) in cells {
                if !cell.value.is_empty() || cell.formula.is_some() || cell.own.is_some() || book.painted(cell.style) {
                    (rows, cols) = (rows.max(r + 1), cols.max(c + 1));
                }
            }
        }
        for m in &self.merged {
            if self.rows.get(&m.0).is_some_and(|r| r.get(&m.1).is_some_and(|c| !c.value.is_empty())) {
                (rows, cols) = (rows.max(m.2 + 1), cols.max(m.3 + 1));
            }
        }
        if let Some((d, _)) = self.anchors(zip) {
            for a in &d.kids {
                let at = |k: &str| a.child(k).map(|e| (e.child("row").and_then(|r| r.words().trim().parse::<usize>().ok()).unwrap_or(0), e.child("col").and_then(|c| c.words().trim().parse::<usize>().ok()).unwrap_or(0)));
                if let Some((r, c)) = at("to").or_else(|| at("from").map(|(r, c)| {
                    let ext = |k: &str| a.child("ext").and_then(|e| e.num(k)).map_or(0., px);
                    (r + (ext("cy") / self.usual.0) as usize, c + (ext("cx") / self.usual.1.max(1.)) as usize)
                })) {
                    (rows, cols) = (rows.max(r + 1), cols.max(c + 1));
                }
            }
        }
        (rows.min(LAST.0), cols.min(LAST.1))
    }
}

/// `count` lines of these sizes, in runs no longer than `most`.
fn runs(count: usize, most: f64, size: impl Fn(usize) -> f64) -> Vec<(usize, usize)> {
    let (mut out, mut from, mut sum) = (Vec::new(), 0, 0.);
    for i in 0..count {
        let s = size(i);
        if sum + s > most && i > from {
            out.push((from, i));
            (from, sum) = (i, 0.);
        }
        sum += s;
    }
    out.push((from, count.max(from + 1)));
    out
}

#[derive(Clone, Default)]
struct Face {
    size: f64,
    name: String,
    bold: Option<bool>,
    italic: bool,
    under: bool,
    struck: bool,
    color: Option<Color>,
    raised: i8,
}

#[derive(Clone, Default)]
struct Xf {
    face: usize,
    fill: usize,
    border: usize,
    code: String,
    across: String,
    down: String,
    wrap: bool,
    indent: f64,
    turn: f64,
    shrink: bool,
}

type Edge = Option<(f64, &'static str, Color)>;

/// A workbook with its styles.
pub struct Book<'a> {
    zip: &'a Zip<'a>,
    theme: Theme,
    said: Said,
    pub sheets: Vec<Sheet>,
    strings: Vec<(String, El)>,
    faces: Vec<Face>,
    fills: Vec<Option<String>>,
    borders: Vec<[Edge; 4]>,
    xfs: Vec<Xf>,
    changes: Vec<El>,
    from_1904: bool,
}

/// The colors older files count, seven signs each.
const INDEXED: &str = "000000 FFFFFF FF0000 00FF00 0000FF FFFF00 FF00FF 00FFFF 000000 FFFFFF FF0000 00FF00 0000FF FFFF00 FF00FF 00FFFF 800000 008000 000080 808000 800080 008080 C0C0C0 808080 9999FF 993366 FFFFCC CCFFFF 660066 FF8080 0066CC CCCCFF 000080 FF00FF FFFF00 00FFFF 800080 800000 008080 0000FF 00CCFF CCFFFF CCFFCC FFFF99 99CCFF FF99CC CC99FF FFCC99 3366FF 33CCCC 99CC00 FFCC00 FF9900 FF6600 666699 969696 003366 339966 003300 333300 993300 993366 333399 333333";

impl<'a> Book<'a> {
    pub fn open(zip: &'a Zip<'a>) -> Result<Book<'a>, String> {
        let book = zip.tree("xl/workbook.xml").ok_or("xl/workbook.xml is missing")?;
        let links = zip.links("xl/workbook.xml");
        let theme_el = links.of("theme").and_then(|t| zip.tree(t));
        let styles = links.of("styles").or(Some("xl/styles.xml")).and_then(|s| zip.tree(s)).unwrap_or_default();
        let strings = links.of("sharedStrings").or(Some("xl/sharedStrings.xml")).and_then(|s| zip.tree(s)).unwrap_or_default();
        let mut out = Book {
            zip,
            theme: Theme::new(theme_el.as_ref(), None),
            said: Said::default(),
            sheets: Vec::new(),
            strings: strings.kids.into_iter().filter(|k| k.name == "si").map(|si| (plain(&si), si)).collect(),
            faces: Vec::new(),
            fills: Vec::new(),
            borders: Vec::new(),
            xfs: Vec::new(),
            changes: styles.child("dxfs").map(|d| d.children("dxf").cloned().collect()).unwrap_or_default(),
            from_1904: book.child("workbookPr").and_then(|p| p.on("date1904")).unwrap_or(false),
        };
        out.styles(&styles);
        let digit = (out.faces.first().map_or(11., |f| f.size) * 7. / 11.).round().max(5.);
        for s in book.child("sheets").into_iter().flat_map(|s| s.children("sheet")) {
            let Some(part) = s.get("r:id").and_then(|id| links.to(id)) else { continue };
            let Some(root) = zip.tree(part) else { continue };
            let name = s.get("name").unwrap_or("Sheet").to_string();
            let hidden = s.get("state").is_some_and(|v| v != "visible");
            if root.name != "worksheet" {
                // A sheet that is one chart.
                out.sheets.push(Sheet { name, hidden, grid: Grid { root, links: zip.links(part), usual: (20., 64.), ..Grid::default() }, pages: vec![Part { rows: (0, 0), cols: (0, 0) }] });
                continue;
            }
            let mut grid = Grid::read(root, zip.links(part), digit);
            out.grow(&mut grid);
            let (rows, cols) = grid.end(zip, &out);
            let down = runs(rows, PAGE.1, |r| grid.height(r));
            let across = runs(cols, PAGE.0, |c| grid.width(c));
            let pages = across.iter().flat_map(|c| down.iter().map(|r| Part { rows: *r, cols: *c })).collect();
            out.sheets.push(Sheet { name, hidden, grid, pages });
        }
        if out.sheets.is_empty() {
            return Err("no sheets found".into());
        }
        Ok(out)
    }

    fn color(&self, el: Option<&El>) -> Option<Color> {
        let el = el?;
        let c = if let Some(rgb) = el.get("rgb") {
            hex(rgb)?
        } else if let Some(t) = el.num("theme") {
            let names = ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
            *self.theme.colors.get(*names.get(t as usize)?)?
        } else {
            let i = el.num("indexed")? as usize;
            hex(INDEXED.get(i.min(64) * 7..)?.get(..6)?)?
        };
        let t = el.num("tint").unwrap_or(0.);
        Some(if t < 0. { lighter(c, |l| l * (1. + t)) } else if t > 0. { lighter(c, |l| l * (1. - t) + t) } else { c })
    }

    fn face(&self, f: &El) -> Face {
        let on = |k: &str| f.child(k).map(|b| b.on("val") != Some(false));
        Face {
            size: f.child("sz").and_then(|s| s.num("val")).unwrap_or(0.),
            name: f.child("name").or(f.child("rFont")).and_then(|n| n.get("val")).unwrap_or("").to_string(),
            bold: on("b"),
            italic: on("i").unwrap_or(false),
            under: on("u").unwrap_or(false),
            struck: on("strike").unwrap_or(false),
            color: self.color(f.child("color")),
            raised: match f.child("vertAlign").and_then(|v| v.get("val")) { Some("superscript") => 1, Some("subscript") => -1, _ => 0 },
        }
    }

    fn fill(&self, f: &El, changed: bool) -> Option<String> {
        if let Some(g) = f.child("gradientFill") {
            let stops: Vec<String> = g.children("stop").filter_map(|s| Some(format!("{} {:.0}%", css(self.color(s.child("color"))?), s.num("position").unwrap_or(0.) * 100.))).collect();
            return (stops.len() > 1).then(|| format!("linear-gradient({:.0}deg,{})", g.num("degree").unwrap_or(0.) + 90., stops.join(",")));
        }
        let p = f.child("patternFill")?;
        let kind = p.get("patternType").unwrap_or(if changed { "solid" } else { "none" });
        let (fg, bg) = (self.color(p.child("fgColor")), self.color(p.child("bgColor")));
        match kind {
            "none" => None,
            // A rule's fill keeps its color where others keep the ground.
            "solid" => if changed { bg.or(fg) } else { fg.or(bg) }.map(css),
            _ => {
                let (a, b) = (fg.unwrap_or([0., 0., 0., 1.]), bg.unwrap_or([255., 255., 255., 1.]));
                let k = match kind { "gray0625" => 0.06, "gray125" => 0.125, "lightGray" => 0.25, "darkGray" => 0.75, _ => 0.4 };
                Some(css([a[0] * k + b[0] * (1. - k), a[1] * k + b[1] * (1. - k), a[2] * k + b[2] * (1. - k), 1.]))
            }
        }
    }

    fn border(&self, b: &El) -> [Edge; 4] {
        ["left", "top", "right", "bottom"].map(|side| {
            let e = b.child(side)?;
            let (w, how) = match e.get("style")? {
                "none" => return None,
                "medium" => (2., "solid"),
                "thick" => (3., "solid"),
                "double" => (3., "double"),
                "dashed" | "dashDot" | "dashDotDot" => (1., "dashed"),
                "mediumDashed" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot" => (2., "dashed"),
                "dotted" | "hair" => (1., "dotted"),
                _ => (1., "solid"),
            };
            Some((w, how, self.color(e.child("color")).unwrap_or([0., 0., 0., 1.])))
        })
    }

    fn styles(&mut self, s: &El) {
        let list = |name: &'static str, one: &'static str| s.child(name).into_iter().flat_map(move |l| l.children(one));
        self.faces = list("fonts", "font").map(|f| self.face(f)).collect();
        self.fills = list("fills", "fill").map(|f| self.fill(f, false)).collect();
        self.borders = list("borders", "border").map(|b| self.border(b)).collect();
        let codes: HashMap<u32, String> = list("numFmts", "numFmt").filter_map(|n| Some((n.num("numFmtId")? as u32, n.get("formatCode")?.to_string()))).collect();
        self.xfs = list("cellXfs", "xf")
            .map(|x| {
                let n = |k: &str| x.num(k).unwrap_or(0.) as usize;
                let id = n("numFmtId") as u32;
                let a = x.child("alignment");
                let at = |k: &str| a.and_then(|a| a.get(k)).unwrap_or("").to_string();
                let turn = a.and_then(|a| a.num("textRotation")).unwrap_or(0.);
                Xf { face: n("fontId"), fill: n("fillId"), border: n("borderId"), code: codes.get(&id).cloned().unwrap_or_else(|| number::builtin(id).into()), across: at("horizontal"), down: at("vertical"), wrap: a.and_then(|a| a.on("wrapText")).unwrap_or(false), indent: a.and_then(|a| a.num("indent")).unwrap_or(0.), turn: if turn > 90. && turn != 255. { 90. - turn } else { turn }, shrink: a.and_then(|a| a.on("shrinkToFit")).unwrap_or(false) }
            })
            .collect();
        if self.xfs.is_empty() {
            self.xfs.push(Xf { code: "General".into(), ..Xf::default() });
        }
        if self.faces.is_empty() {
            self.faces.push(Face { size: 11., name: "Calibri".into(), ..Face::default() });
        }
    }

    fn xf(&self, style: usize) -> &Xf {
        self.xfs.get(style).unwrap_or(&self.xfs[0])
    }

    /// Whether an empty cell of this style can be seen.
    fn painted(&self, style: usize) -> bool {
        let x = self.xf(style);
        self.fills.get(x.fill).is_some_and(Option::is_some) || self.borders.get(x.border).is_some_and(|b| b.iter().any(Option::is_some))
    }

    /// What a cell says: its words, whether they are a number, the color its
    /// format gives, what stands at its left edge.
    fn said_by(&self, c: &Cell) -> (String, bool, Option<&'static str>, String) {
        let code = &self.xf(c.style).code;
        let text = |t: String| (if code == "@" || code == "General" { t } else { number::write_text(code, &t) }, false, None, String::new());
        match c.kind.as_str() {
            "s" => text(c.value.trim().parse::<usize>().ok().and_then(|i| self.strings.get(i)).map(|s| s.0.clone()).unwrap_or_default()),
            "inlineStr" => text(c.own.as_ref().map(plain).unwrap_or_default()),
            "str" | "e" | "d" => text(c.value.clone()),
            "b" => text(if c.value.trim() == "1" { "TRUE".into() } else { "FALSE".into() }),
            _ => match c.value.trim().parse::<f64>() {
                Ok(v) => {
                    let v = if self.from_1904 && number::is_date(code) { v + 1462. } else { v };
                    let w = number::write(code, v);
                    (w.text, true, w.color, w.left)
                }
                Err(_) => (c.value.clone(), false, None, String::new()),
            },
        }
    }

    /// Rows without a height of their own are as high as what is in them.
    fn grow(&self, g: &mut Grid) {
        let mut found = Vec::new();
        for (r, cells) in &g.rows {
            if g.high.get(r).is_some_and(|h| h.0 >= 0.) {
                continue;
            }
            let mut need = 0f64;
            for (c, cell) in cells {
                if cell.value.is_empty() && cell.own.is_none() || g.merged.iter().any(|m| m.0 <= *r && *r <= m.2 && m.1 <= *c && *c <= m.3) {
                    continue;
                }
                let x = self.xf(cell.style);
                let size = self.faces.get(x.face).map_or(11., |f| f.size) * 4. / 3.;
                let lines = if x.wrap {
                    let room = (g.width(*c) - 6.).max(size);
                    self.said_by(cell).0.lines().map(|l| (l.chars().count() as f64 * size * 0.5 / room).ceil().max(1.)).sum::<f64>().max(1.)
                } else {
                    1.
                };
                need = need.max(lines * size * 1.3 + 1.);
            }
            if need > g.usual.0 * 1.05 {
                found.push((*r, need.min(546.)));
            }
        }
        for (r, h) in found {
            g.high.entry(r).or_insert((-1., 0)).0 = h;
        }
    }

    /// The pages asked for, each a sheet's number and the page of it.
    pub fn draw(self, wanted: &[(usize, usize)]) -> Drawing {
        let mut out = String::new();
        for (n, &(s, p)) in wanted.iter().enumerate() {
            let Some(sheet) = self.sheets.get(s) else { continue };
            let Some(part) = sheet.pages.get(p) else { continue };
            out += &self.page(sheet, part, n + 1);
        }
        Drawing::new(out, self.said)
    }

    fn page(&self, sheet: &Sheet, part: &Part, n: usize) -> String {
        let g = &sheet.grid;
        let anchors = g.anchors(self.zip);
        if part.rows == (0, 0) && part.cols == (0, 0) {
            let at = Place { w: 1000., h: 620., ..Place::default() };
            let inner = anchors.as_ref().and_then(|(d, links)| Some((d.find("chart")?, links))).and_then(|(c, links)| chart::draw(&self.look(links), links.to(c.get("r:id")?)?, at.w, at.h));
            return format!("<section class=page data-n={n} data-name=\"sheet {}\" style=\"width:1000px;height:620px\">{}</section>", html(&sheet.name), inner.unwrap_or_else(|| "<div class=\"g gone\">chart</div>".into()));
        }
        let (rows, cols) = (part.rows, part.cols);
        let xs: Vec<f64> = (cols.0..=cols.1).scan(RIM.0, |x, c| { let at = *x; *x += g.width(c); Some(at) }).collect();
        let ys: Vec<f64> = (rows.0..=rows.1).scan(RIM.1, |y, r| { let at = *y; *y += g.height(r); Some(at) }).collect();
        let (w, h) = (*xs.last().unwrap() + 1., *ys.last().unwrap() + 1.);
        let mut out = format!("<section class=page data-n={n} data-name=\"sheet {}, {}{}:{}{}\" style=\"width:{w:.0}px;height:{h:.0}px\">", html(&sheet.name), letters(cols.0), rows.0 + 1, letters(cols.1 - 1), rows.1);
        let lines = g.root.at("sheetViews/sheetView").and_then(|v| v.on("showGridLines")) != Some(false);
        if lines {
            out += &xs.iter().map(|x| format!("<div class=s style=\"left:{x:.0}px;top:0;width:1px;height:{h:.0}px;margin-left:-1px;background:#dcdcdc\"></div>")).collect::<String>();
            out += &ys.iter().map(|y| format!("<div class=s style=\"left:0;top:{y:.0}px;width:{w:.0}px;height:1px;margin-top:-1px;background:#dcdcdc\"></div>")).collect::<String>();
        }
        let rules = self.rules(g);
        let tables = self.tables(g);
        // The place of cells on the page, those of merged ones together.
        let span = |r0: usize, c0: usize, r1: usize, c1: usize| {
            let x = if c0 >= cols.0 { xs[(c0 - cols.0).min(xs.len() - 1)] } else { RIM.0 - g.left(c0, cols.0) };
            let y = if r0 >= rows.0 { ys[(r0 - rows.0).min(ys.len() - 1)] } else { RIM.1 - g.top(r0, rows.0) };
            (x, y, g.left(c0, c1 + 1), g.top(r0, r1 + 1))
        };
        let mut texts = String::new();
        let mut covered: HashSet<(usize, usize)> = HashSet::new();
        let mut list: Vec<(usize, usize, usize, usize)> = Vec::new();
        for m in &g.merged {
            if m.0 < rows.1 && m.2 >= rows.0 && m.1 < cols.1 && m.3 >= cols.0 {
                list.push(*m);
                for r in m.0.max(rows.0)..=m.2.min(rows.1) {
                    for c in m.1.max(cols.0)..=m.3.min(cols.1) {
                        covered.insert((r, c));
                    }
                }
            }
        }
        for r in rows.0..rows.1 {
            for c in cols.0..cols.1 {
                if !covered.contains(&(r, c)) {
                    list.push((r, c, r, c));
                }
            }
        }
        let none = Cell { style: 0, kind: "n".into(), value: String::new(), formula: None, own: None };
        for (r0, c0, r1, c1) in list {
            let cell = g.rows.get(&r0).and_then(|r| r.get(&c0));
            let style = cell.map(|c| c.style).or_else(|| g.high.get(&r0).map(|h| h.1).filter(|s| *s > 0)).or_else(|| g.wide.iter().find(|w| w.0 <= c0 && c0 <= w.1).map(|w| w.3)).unwrap_or(0);
            let xf = self.xf(style);
            let (x, y, w, h) = span(r0, c0, r1, c1);
            if w <= 0. || h <= 0. {
                continue;
            }
            let mut face = self.faces.get(xf.face).cloned().unwrap_or_default();
            let mut ground = self.fills.get(xf.fill).cloned().flatten();
            let mut edges = self.borders.get(xf.border).copied().unwrap_or_default();
            if (r0, c0) != (r1, c1) {
                // The far edges are kept by the cells there.
                let far = |r: usize, c: usize| g.rows.get(&r).and_then(|x| x.get(&c)).and_then(|x| self.borders.get(self.xf(x.style).border)).copied().unwrap_or_default();
                edges[2] = edges[2].or(far(r0, c1)[2]);
                edges[3] = edges[3].or(far(r1, c0)[3]);
            }
            let mut bar = String::new();
            if let Some(t) = tables.iter().find(|t| t.area.0 <= r0 && r0 <= t.area.2 && t.area.1 <= c0 && c0 <= t.area.3) {
                t.paint(r0, &mut ground, &mut face, &mut edges);
            }
            let cell = cell.unwrap_or(&none);
            let value = cell.value.trim().parse::<f64>().ok().filter(|_| cell.kind == "n");
            let (text, counted, color, start) = self.said_by(cell);
            for rule in rules.iter().filter(|u| u.areas.iter().any(|a| a.0 <= r0 && r0 <= a.2 && a.1 <= c0 && c0 <= a.3)) {
                rule.paint(self, value, &text, &mut ground, &mut face, &mut bar);
            }
            if ground.is_some() || !bar.is_empty() || edges.iter().any(Option::is_some) {
                let line = |name: &str, e: Edge| e.map(|(w, how, c)| format!("border-{name}:{w}px {how} {};", css(c))).unwrap_or_default();
                out += &format!("<div class=s style=\"left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px;background:{};{}{}{}{}\">{bar}</div>", x - 1., y - 1., w + 1., h + 1., ground.unwrap_or_else(|| "none".into()), line("left", edges[0]), line("top", edges[1]), line("right", edges[2]), line("bottom", edges[3]));
            }
            let missing = cell.formula.as_ref().filter(|f| cell.value.is_empty() && !f.is_empty() && cell.kind != "str");
            if missing.is_some() {
                self.said.miss("results of formulas the file does not keep (the formula stands in the cell; a spreadsheet program works them out when it opens the file)");
            }
            let text = missing.map_or(text, |f| format!("={f}"));
            if text.is_empty() && start.is_empty() {
                continue;
            }
            // Words run on over empty cells beside them.
            let across = match xf.across.as_str() {
                "" | "general" => if counted { "right" } else if matches!(cell.kind.as_str(), "b" | "e") { "center" } else { "left" },
                "centerContinuous" => "center",
                "fill" | "justify" | "distributed" => "left",
                a => a,
            };
            let (mut x, mut w) = (x, w);
            if !counted && !xf.wrap && xf.turn == 0. && (r0, c0) == (r1, c1) {
                let empty = |c: usize| g.rows.get(&r0).and_then(|r| r.get(&c)).is_none_or(|k| k.value.is_empty() && k.formula.is_none() && k.own.is_none()) && !g.merged.iter().any(|m| m.0 <= r0 && r0 <= m.2 && m.1 <= c && c <= m.3);
                if across != "right" {
                    for c in (c1 + 1..cols.1).take_while(|c| empty(*c)) {
                        w += g.width(c);
                    }
                }
                if across != "left" {
                    for c in (cols.0..c0).rev().take_while(|c| empty(*c)) {
                        (x, w) = (x - g.width(c), w + g.width(c));
                        if across == "center" && x + w / 2. < span(r0, c0, r1, c1).0 {
                            break;
                        }
                    }
                }
            }
            // Centered words stay in the middle of their own cell.
            if across == "center" && !counted {
                let own = span(r0, c0, r1, c1);
                let mid = own.0 + own.2 / 2.;
                let half = (mid - x).min(x + w - mid);
                (x, w) = (mid - half, half * 2.);
            }
            let ink = missing.map(|_| "#888".to_string()).or(color.map(str::to_string)).unwrap_or_else(|| css(face.color.unwrap_or([0., 0., 0., 1.])));
            let inside = match (cell.kind.as_str(), missing) {
                ("s", None) => cell.value.trim().parse::<usize>().ok().and_then(|i| self.strings.get(i)).map(|s| self.rich(&s.1, &text)),
                ("inlineStr", None) => cell.own.as_ref().map(|o| self.rich(o, &text)),
                _ => None,
            }
            .unwrap_or_else(|| html(&text));
            let stands = match xf.down.as_str() { "top" => "flex-start", "center" => "center", "justify" | "distributed" => "flex-start", _ => "flex-end" };
            let lies = match across { "right" => "flex-end", "center" => "center", _ => "flex-start" };
            let pad = 3. + xf.indent * 9.;
            let turned = match xf.turn {
                0. => String::new(),
                255. => "writing-mode:vertical-rl;text-orientation:upright;".into(),
                t if t == 90. => "writing-mode:vertical-rl;transform:rotate(180deg);".into(),
                t if t == -90. => "writing-mode:vertical-rl;".into(),
                t => format!("transform:rotate({:.0}deg);", -t),
            };
            let marks = if counted { format!(" class=n data-s={}{}", xf.shrink as u8, if xf.code == "General" { format!(" data-v=\"{}\"", html(&cell.value)) } else { String::new() }) } else { String::new() };
            texts += &format!(
                "<div class=c style=\"left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px;align-items:{stands};justify-content:{};padding:0 {:.0}px 1px {:.0}px;{}\">{}<span{marks} style=\"{}{turned}{}\">{inside}</span></div>",
                if start.is_empty() { lies } else { "space-between" },
                if across == "right" { pad } else { 3. },
                if across == "right" { 3. } else { pad },
                if xf.turn != 0. { "overflow:visible;" } else { "" },
                if start.trim().is_empty() { String::new() } else { format!("<span style=\"{}\">{}</span>", self.face_css(&face, &ink), html(&start)) },
                self.face_css(&face, &ink),
                if xf.wrap { format!("flex:auto;min-width:0;white-space:pre-wrap;overflow-wrap:break-word;text-align:{across};") } else { String::new() },
            );
        }
        out += &texts;
        if let Some((d, links)) = &anchors {
            out += &self.things(d, links, g, (rows.0, cols.0));
        }
        if g.links.of("comments").is_some() || g.links.of("threadedComment").is_some() {
            self.said.miss("notes on cells");
        }
        if g.root.find("sparklineGroups").is_some() {
            self.said.miss("small charts in cells");
        }
        for (i, c) in (cols.0..cols.1).enumerate().filter(|(_, c)| g.width(*c) > 0.) {
            out += &format!("<div class=hx style=\"left:{:.0}px;top:0;width:{:.0}px;height:{:.0}px\">{}</div>", xs[i], g.width(c), RIM.1, letters(c));
        }
        for (i, r) in (rows.0..rows.1).enumerate().filter(|(_, r)| g.height(*r) > 0.) {
            out += &format!("<div class=hx style=\"left:0;top:{:.0}px;width:{:.0}px;height:{:.0}px\">{}</div>", ys[i], RIM.0, g.height(r), r + 1);
        }
        out + &format!("<div class=hx style=\"left:0;top:0;width:{:.0}px;height:{:.0}px\"></div></section>", RIM.0, RIM.1)
    }

    fn face_css(&self, f: &Face, ink: &str) -> String {
        let size = if f.size > 0. { f.size } else { 11. } * if f.raised != 0 { 0.7 } else { 1. };
        format!("font:{} {} {size:.2}pt {};line-height:1.22;color:{ink};text-decoration:{};{}", if f.italic { "italic" } else { "normal" }, if f.bold == Some(true) { 700 } else { 400 }, font(&self.said, if f.name.is_empty() { "Calibri" } else { &f.name }), if f.struck { "line-through" } else if f.under { "underline" } else { "none" }, match f.raised { 1 => "vertical-align:super;", -1 => "vertical-align:sub;", _ => "" })
    }

    /// The words of a cell whose parts look different.
    fn rich(&self, si: &El, plain: &str) -> String {
        if si.child("r").is_none() {
            return html(plain);
        }
        si.children("r")
            .map(|r| {
                let t = html(&r.child("t").map(El::words).unwrap_or_default());
                match r.child("rPr") {
                    Some(p) => {
                        let f = self.face(p);
                        format!("<span style=\"{}\">{t}</span>", self.face_css(&f, &css(f.color.unwrap_or([0., 0., 0., 1.]))))
                    }
                    None => t,
                }
            })
            .collect()
    }

    fn look<'b>(&'b self, links: &'b Links) -> Look<'b> {
        Look { zip: self.zip, theme: &self.theme, said: &self.said, links }
    }

    /// Pictures, shapes and charts that lie over the cells.
    fn things(&self, d: &El, links: &Links, g: &Grid, (r0, c0): (usize, usize)) -> String {
        let look = self.look(links);
        let mut out = String::new();
        for a in &d.kids {
            let spot = |k: &str| {
                let e = a.child(k)?;
                let n = |k: &str| e.child(k).and_then(|v| v.words().trim().parse::<f64>().ok()).unwrap_or(0.);
                let (row, col) = (n("row") as usize, n("col") as usize);
                let x = if col >= c0 { g.left(c0, col.min(LAST.1)) } else { -g.left(col, c0) };
                let y = if row >= r0 { g.top(r0, row.min(LAST.0)) } else { -g.top(row, r0) };
                Some((x + px(n("colOff")).min(g.width(col)) + RIM.0, y + px(n("rowOff")).min(g.height(row)) + RIM.1))
            };
            let ext = |k: &str| a.child("ext").and_then(|e| e.num(k)).map_or(0., px);
            let (x, y) = match spot("from") {
                Some(p) => p,
                None => {
                    let pos = |k: &str| a.child("pos").and_then(|p| p.num(k)).map_or(0., px);
                    (pos("x") + RIM.0 - g.left(0, c0), pos("y") + RIM.1 - g.top(0, r0))
                }
            };
            let (w, h) = spot("to").map_or((ext("cx"), ext("cy")), |(x1, y1)| (x1 - x, y1 - y));
            for e in &a.kids {
                if matches!(e.name.as_str(), "sp" | "cxnSp" | "pic" | "graphicFrame" | "grpSp") {
                    let turn = e.at("spPr/xfrm");
                    let at = Place { x, y, w: w.max(1.), h: h.max(1.), turn: turn.and_then(|t| t.num("rot")).unwrap_or(0.) / 60_000., flip: (turn.and_then(|t| t.on("flipH")).unwrap_or(false), turn.and_then(|t| t.on("flipV")).unwrap_or(false)) };
                    out += &self.thing(e, &look, at);
                }
            }
        }
        out
    }

    fn thing(&self, e: &El, look: &Look, at: Place) -> String {
        match e.name.as_str() {
            "pic" => look.picture(e, &[], e.child("style"), at),
            "graphicFrame" => {
                let drawn = e.find("chart").and_then(|c| c.get("r:id")).and_then(|id| look.links.to(id)).and_then(|p| chart::draw(look, p, at.w, at.h));
                if drawn.is_none() {
                    self.said.miss("some charts (their place is marked)");
                }
                drawn.map_or_else(|| look.stand_in(at, "chart"), |d| at.boxed(&d))
            }
            "grpSp" => {
                let inner = e.at("grpSpPr/xfrm");
                let frame = WHOLE.group(inner);
                let home = inner.and_then(|x| WHOLE.place(x)).unwrap_or(at);
                let list: String = e.kids.iter().filter(|k| matches!(k.name.as_str(), "sp" | "cxnSp" | "pic")).filter_map(|k| Some((k, frame.place(k.at("spPr/xfrm")?)?))).map(|(k, p)| self.thing(k, look, Place { x: p.x - home.x, y: p.y - home.y, ..p })).collect();
                at.boxed(&list)
            }
            _ => {
                let props: Vec<&El> = e.child("spPr").into_iter().collect();
                look.shape(&props, e.child("style"), at, |inset| {
                    let Some(body) = e.child("txBody") else { return String::new() };
                    let over = e.at("style/fontRef").and_then(|f| self.theme.color(f, None));
                    let base = Style::plain(self.theme.named("tx1"), Some(11.));
                    let frames: Vec<&El> = body.child("bodyPr").into_iter().collect();
                    framed(&frames, inset, &paragraphs(look, body, &[], &base, over, None))
                })
            }
        }
    }

    fn tables(&self, g: &Grid) -> Vec<Table> {
        let parts = g.root.child("tableParts").into_iter().flat_map(|t| t.children("tablePart")).filter_map(|t| g.links.to(t.get("r:id")?)).filter_map(|p| self.zip.tree(p));
        parts
            .filter_map(|t| {
                let info = t.child("tableStyleInfo");
                let name = info.and_then(|i| i.get("name")).unwrap_or("").to_string();
                let n: usize = name.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().ok()?;
                let color = match (n - 1) % 7 { 0 => self.theme.named("tx1"), k => self.theme.named(&format!("accent{k}")) }?;
                Some(Table { area: area(t.get("ref")?)?, head: t.num("headerRowCount").unwrap_or(1.) as usize, foot: t.num("totalsRowCount").unwrap_or(0.) as usize, bands: info.and_then(|i| i.on("showRowStripes")).unwrap_or(false), family: if name.contains("Dark") { 7 } else { (n - 1) / 7 + if name.contains("Light") { 0 } else { 3 } }, color })
            })
            .collect()
    }

    fn rules(&self, g: &Grid) -> Vec<Rule> {
        let mut out = Vec::new();
        for f in g.root.children("conditionalFormatting") {
            let areas: Vec<_> = f.get("sqref").unwrap_or("").split_whitespace().filter_map(area).collect();
            for r in f.children("cfRule") {
                let inside = || -> Vec<f64> {
                    let mut v: Vec<f64> = areas.iter().flat_map(|a| g.rows.range(a.0..=a.2).flat_map(|(_, row)| row.range(a.1..=a.3))).filter(|(_, c)| c.kind == "n").filter_map(|(_, c)| c.value.trim().parse().ok()).collect();
                    v.sort_by(f64::total_cmp);
                    v
                };
                let point = |c: &El, v: &[f64]| -> f64 {
                    let n = c.num("val").unwrap_or(0.);
                    let (lo, hi) = (v.first().copied().unwrap_or(0.), v.last().copied().unwrap_or(1.));
                    match c.get("type") {
                        Some("min" | "autoMin") => lo,
                        Some("max" | "autoMax") => hi,
                        Some("percent") => lo + (hi - lo) * n / 100.,
                        Some("percentile") => v.get(((v.len().max(1) - 1) as f64 * n / 100.).round() as usize).copied().unwrap_or(n),
                        _ => n,
                    }
                };
                let words = |i: usize| r.children("formula").nth(i).map(El::words).unwrap_or_default();
                let change = r.num("dxfId").and_then(|i| self.changes.get(i as usize)).cloned();
                let how = match r.get("type").unwrap_or("") {
                    "colorScale" => {
                        let (Some(s), v) = (r.child("colorScale"), inside()) else { continue };
                        How::Scale(s.children("cfvo").map(|c| point(c, &v)).zip(s.children("color").filter_map(|c| self.color(Some(c)))).collect())
                    }
                    "dataBar" => {
                        let (Some(s), v) = (r.child("dataBar"), inside()) else { continue };
                        let ends: Vec<f64> = s.children("cfvo").map(|c| point(c, &v)).collect();
                        let from = if s.child("cfvo").and_then(|c| c.get("type")) == Some("min") { ends.first().copied().unwrap_or(0.).min(0.) } else { ends.first().copied().unwrap_or(0.) };
                        How::Bar(from, ends.get(1).copied().unwrap_or(1.), self.color(s.child("color")).unwrap_or([99., 142., 198., 1.]))
                    }
                    "iconSet" => {
                        let (Some(s), v) = (r.child("iconSet"), inside()) else { continue };
                        let from: Vec<(f64, bool)> = s.children("cfvo").map(|c| (point(c, &v), c.on("gte") != Some(false))).collect();
                        How::Icons { name: s.get("iconSet").unwrap_or("3TrafficLights1").into(), from, turned: s.on("reverse") == Some(true) }
                    }
                    "cellIs" if words(0).trim_matches('"').parse::<f64>().is_ok() || words(0).starts_with('"') => How::Is(r.get("operator").unwrap_or("equal").into(), words(0).trim_matches('"').into(), words(1).trim_matches('"').into()),
                    "containsText" => How::Has(r.get("text").unwrap_or("").to_lowercase()),
                    "aboveAverage" => {
                        let v = inside();
                        How::Is(if r.on("aboveAverage") == Some(false) { "lessThan" } else { "greaterThan" }.into(), (v.iter().sum::<f64>() / v.len().max(1) as f64).to_string(), String::new())
                    }
                    "top10" => {
                        let (v, n) = (inside(), r.num("rank").unwrap_or(10.));
                        let n = if r.on("percent") == Some(true) { (v.len() as f64 * n / 100.).max(1.) } else { n } as usize;
                        let low = r.on("bottom") == Some(true);
                        let Some(edge) = (if low { v.get(n.max(1) - 1).or(v.last()) } else { v.iter().rev().nth(n.max(1) - 1).or(v.first()) }) else { continue };
                        How::Is(if low { "lessThanOrEqual" } else { "greaterThanOrEqual" }.into(), edge.to_string(), String::new())
                    }
                    _ => {
                        self.said.miss("colors some rules give to cells");
                        continue;
                    }
                };
                out.push(Rule { areas: areas.clone(), how, change });
            }
        }
        out
    }
}

struct Table {
    area: (usize, usize, usize, usize),
    head: usize,
    foot: usize,
    bands: bool,
    /// Three light families, four medium ones, the dark ones.
    family: usize,
    color: Color,
}

impl Table {
    /// About as Office's own table styles look; what a cell says itself stays.
    fn paint(&self, row: usize, ground: &mut Option<String>, face: &mut Face, edges: &mut [Edge; 4]) {
        let tint = |k: f64| css(lighter(self.color, |l| l * (1. - k) + k));
        let line = Some((1., "solid", self.color));
        let pale = Some((1., "solid", lighter(self.color, |l| l * 0.6 + 0.4)));
        let last = row == self.area.2;
        if self.family == 6 {
            // Every cell tinted, every second row more, the head like the rest.
            let head = row < self.area.0 + self.head;
            if head || self.foot > 0 && row + self.foot > self.area.2 {
                face.bold = face.bold.or(Some(true));
            }
            let more = !head && self.bands && (row - self.area.0 - self.head) % 2 == 0;
            ground.get_or_insert(tint(if more { 0.6 } else { 0.8 }));
            edges.iter_mut().for_each(|e| *e = e.or(pale));
            return;
        }
        if row < self.area.0 + self.head {
            face.bold = face.bold.or(Some(true));
            if self.family == 0 || self.family == 2 {
                edges[1] = edges[1].or(line);
                edges[3] = edges[3].or(line);
                if self.family == 2 {
                    (edges[0], edges[2]) = (edges[0].or(line), edges[2].or(line));
                }
            } else {
                if ground.is_none() && face.color.is_none_or(|c| c[..3] == [0., 0., 0.]) {
                    face.color = Some([255., 255., 255., 1.]);
                }
                ground.get_or_insert(css(self.color));
            }
            return;
        }
        if self.foot > 0 && row + self.foot > self.area.2 {
            face.bold = face.bold.or(Some(true));
            edges[1] = edges[1].or(line);
        } else if self.bands && self.family != 1 && (row - self.area.0 - self.head) % 2 == 0 {
            ground.get_or_insert(tint(match self.family { 7 => 0.4, 4 => 0.6, _ => 0.8 }));
        } else if matches!(self.family, 4 | 7) {
            ground.get_or_insert(tint(if self.family == 7 { 0.6 } else { 0.8 }));
        }
        match self.family {
            0 if !last => {}
            2 => edges.iter_mut().for_each(|e| *e = e.or(line)),
            4 => edges[3] = edges[3].or(Some((1., "solid", [255., 255., 255., 1.]))),
            0 | 1 => edges[3] = edges[3].or(line),
            _ => edges[3] = edges[3].or(pale),
        }
    }
}

struct Rule {
    areas: Vec<(usize, usize, usize, usize)>,
    how: How,
    change: Option<El>,
}

enum How {
    Scale(Vec<(f64, Color)>),
    Bar(f64, f64, Color),
    Icons { name: String, from: Vec<(f64, bool)>, turned: bool },
    Is(String, String, String),
    Has(String),
}

impl Rule {
    fn paint(&self, book: &Book, value: Option<f64>, text: &str, ground: &mut Option<String>, face: &mut Face, bar: &mut String) {
        let fits = match (&self.how, value) {
            (How::Scale(points), Some(v)) => {
                let Some(first) = points.first() else { return };
                let mut c = first.1;
                for w in points.windows(2) {
                    if v >= w[0].0 {
                        let k = ((v - w[0].0) / (w[1].0 - w[0].0).max(1e-12)).clamp(0., 1.);
                        c = [0, 1, 2, 3].map(|i| w[0].1[i] * (1. - k) + w[1].1[i] * k);
                    }
                }
                *ground = Some(css(c));
                return;
            }
            (How::Bar(lo, hi, c), Some(v)) => {
                let k = ((v - lo) / (hi - lo).max(1e-12)).clamp(0., 1.) * 100.;
                *bar = format!("<div style=\"height:100%;width:{k:.1}%;background:{}\"></div>", css(*c));
                return;
            }
            (How::Icons { name, from, turned }, Some(v)) => {
                let many = from.len().max(2);
                let at = from.iter().rposition(|(p, also)| v > *p || *also && v == *p).unwrap_or(0);
                let at = if *turned { many - 1 - at } else { at };
                // From worst to best: red, orange, yellow, light green, green.
                let colors = ["#c8372d", "#e58a2b", "#e6b422", "#8cb84a", "#4e9a4e"];
                let color = if name.contains("Gray") || name.contains("Rating") || name.contains("Quarters") || name.contains("Boxes") { "#6a6a6a" } else { colors[at * 4 / (many - 1)] };
                let sign = if name.contains("Arrows") || name.contains("Triangles") {
                    match (at, many) { (0, _) => "▼", (a, m) if a + 1 == m => "▲", (a, 4 | 5) if a * 2 < many - 1 => "◢", (a, 4 | 5) if a * 2 > many - 1 => "◥", _ => "▶" }
                } else if name.contains("Signs") {
                    ["◆", "▲", "●"][at.min(2)]
                } else if name.contains("Symbols") {
                    ["✖", "!", "✔"][at.min(2)]
                } else if name.contains("Flags") {
                    "⚑"
                } else if name.contains("Rating") || name.contains("Quarters") || name.contains("Boxes") {
                    ["○", "◔", "◑", "◕", "●"][(at * 4 / (many - 1)).min(4)]
                } else {
                    "●"
                };
                *bar = format!("<div style=\"position:absolute;left:3px;top:0;bottom:0;display:flex;align-items:center;font:13px sans-serif;color:{color}\">{sign}</div>");
                return;
            }
            (How::Is(how, a, b), v) => match (v, a.parse::<f64>()) {
                (Some(v), Ok(a)) => match how.as_str() {
                    "greaterThan" => v > a,
                    "greaterThanOrEqual" => v >= a,
                    "lessThan" => v < a,
                    "lessThanOrEqual" => v <= a,
                    "notEqual" => v != a,
                    "between" => b.parse::<f64>().is_ok_and(|b| v >= a && v <= b),
                    "notBetween" => b.parse::<f64>().is_ok_and(|b| v < a || v > b),
                    _ => v == a,
                },
                (None, _) if how == "equal" => !text.is_empty() && text.eq_ignore_ascii_case(a),
                (None, _) if how == "notEqual" => !text.eq_ignore_ascii_case(a),
                _ => false,
            },
            (How::Has(t), _) => !t.is_empty() && text.to_lowercase().contains(t),
            _ => false,
        };
        if let Some(d) = self.change.as_ref().filter(|_| fits) {
            if let Some(f) = d.child("fill").and_then(|f| book.fill(f, true)) {
                *ground = Some(f);
            }
            if let Some(f) = d.child("font").map(|f| book.face(f)) {
                face.color = f.color.or(face.color);
                face.bold = f.bold.or(face.bold);
                face.italic |= f.italic;
                face.struck |= f.struck;
            }
        }
    }
}

/// The words of a string, without the reading aids beside them.
fn plain(si: &El) -> String {
    si.kids
        .iter()
        .map(|k| match k.name.as_str() {
            "t" => k.words(),
            "r" => k.child("t").map(El::words).unwrap_or_default(),
            _ => String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip::testkit;

    fn book(sheet: &str, styles: &str) -> Vec<u8> {
        testkit::zip(&[
            ("xl/workbook.xml", r#"<workbook><sheets><sheet name="Costs &amp; more" r:id="rId1"/></sheets></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="x/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="x/styles" Target="styles.xml"/></Relationships>"#),
            ("xl/worksheets/sheet1.xml", sheet),
            ("xl/styles.xml", styles),
        ])
    }

    #[test]
    fn a_cell_keeps_its_look_and_a_formula_without_a_result_is_said() {
        let styles = r#"<styleSheet><fonts><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="14"/><color rgb="FFFFFFFF"/></font></fonts><fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FF112233"/></patternFill></fill></fills><borders><border/></borders><cellXfs><xf/><xf fontId="1" fillId="1" numFmtId="4"/></cellXfs></styleSheet>"#;
        let sheet = r#"<worksheet><cols><col min="1" max="1" width="20"/></cols><sheetData><row r="1"><c r="A1" s="1"><v>1234.5</v></c><c r="B1" t="inlineStr"><is><t>a &lt; b</t></is></c></row><row r="3"><c r="C3"><f>SUM(A1:B1)</f></c></row></sheetData></worksheet>"#;
        let bytes = book(sheet, styles);
        let zip = Zip::parse(&bytes).unwrap();
        let b = Book::open(&zip).unwrap();
        assert_eq!((b.sheets.len(), b.sheets[0].pages.len(), b.sheets[0].name.as_str()), (1, 1, "Costs & more"));
        assert_eq!(b.sheets[0].pages[0], Part { rows: (0, 3), cols: (0, 3) });
        let d = b.draw(&[(0, 0)]);
        assert!(d.html.contains("1,234.50") && d.html.contains("#112233") && d.html.contains("a &lt; b") && d.html.contains("=SUM(A1:B1)"));
        assert!(d.html.contains("sheet Costs &amp; more, A1:C3"));
        assert!(d.missing.iter().any(|m| m.contains("results of formulas")), "{:?}", d.missing);
    }

    #[test]
    fn a_long_sheet_takes_several_pages() {
        let rows: String = (1..=200).map(|r| format!("<row r=\"{r}\"><c r=\"A{r}\"><v>{r}</v></c></row>")).collect();
        let bytes = book(&format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"), "<styleSheet/>");
        let zip = Zip::parse(&bytes).unwrap();
        let b = Book::open(&zip).unwrap();
        assert_eq!(b.sheets[0].pages.len(), 4);
        let d = b.draw(&[(0, 3)]);
        assert!(d.html.contains(">200<") && !d.html.contains(">100<"));
    }

    #[test]
    fn places_are_read_and_written() {
        assert_eq!((place("BC12"), place("$A$1"), place("7")), (Some((11, 54)), Some((0, 0)), None));
        assert_eq!((letters(0), letters(25), letters(54), letters(702)), ("A".into(), "Z".into(), "BC".into(), "AAA".into()));
        assert_eq!(area("C4:A1"), Some((0, 0, 3, 2)));
        assert_eq!(INDEXED.len(), 64 * 7 - 1);
    }
}
