//! Slides as pages.

use crate::look::{Color, Frame, Look, Place, Said, Theme, WHOLE};
use crate::words::{framed, paragraphs, Style};
use crate::xml::El;
use crate::zip::{Links, Zip};
use crate::{chart, Drawing};

/// The slides in the order they are shown, and which of them are hidden.
pub fn list(zip: &Zip) -> Vec<String> {
    let links = zip.links("ppt/presentation.xml");
    let Some(p) = zip.tree("ppt/presentation.xml") else { return Vec::new() };
    p.child("sldIdLst").into_iter().flat_map(|l| l.children("sldId")).filter_map(|s| links.to(s.get("r:id")?).map(str::to_string)).filter(|s| zip.has(s)).collect()
}

/// One of the parts a slide is drawn from.
struct Layer {
    el: El,
    links: Links,
}

fn layer(zip: &Zip, part: Option<&str>) -> Option<Layer> {
    let part = part?;
    Some(Layer { el: zip.tree(part)?, links: zip.links(part) })
}

/// The slides asked for, counted from one.
pub fn draw(zip: &Zip, wanted: &[usize]) -> Result<Drawing, String> {
    let parts = list(zip);
    if parts.is_empty() {
        return Err("no slides found".into());
    }
    let show = zip.tree("ppt/presentation.xml").unwrap_or_default();
    let size = |k: &str, usual: f64| show.child("sldSz").and_then(|s| s.num(k)).filter(|v| *v > 0.).unwrap_or(usual) / 9525.;
    let (w, h) = (size("cx", 12_192_000.), size("cy", 6_858_000.));
    let said = Said::default();
    let mut out = String::new();
    for &n in wanted {
        let Some(part) = n.checked_sub(1).and_then(|i| parts.get(i)) else { continue };
        let Some(slide) = layer(zip, Some(part)) else {
            said.miss(format!("slide {n} (its part cannot be read)"));
            continue;
        };
        let layout = layer(zip, slide.links.of("slideLayout"));
        let master = layer(zip, layout.as_ref().and_then(|l| l.links.of("slideMaster")));
        let theme_part = master.as_ref().and_then(|m| m.links.of("theme"));
        let theme_el = theme_part.and_then(|t| zip.tree(t));
        let map = [Some(&slide), layout.as_ref()].into_iter().flatten().find_map(|l| l.el.at("clrMapOvr/overrideClrMapping")).or_else(|| master.as_ref().and_then(|m| m.el.child("clrMap")));
        let mut theme = Theme::new(theme_el.as_ref(), map);
        theme.links = theme_part.map(|t| zip.links(t)).unwrap_or_default();
        let page = Page { zip, theme: &theme, said: &said, layout: layout.as_ref(), master: master.as_ref(), general: show.child("defaultTextStyle"), n };
        let layers = [Some(&slide), layout.as_ref(), master.as_ref()];
        let ground = layers.into_iter().flatten().find_map(|l| {
            let bg = l.el.at("cSld/bg")?;
            let look = page.look(&l.links);
            match (bg.child("bgPr"), bg.child("bgRef")) {
                (Some(p), _) => look.fill(p, None),
                (_, Some(r)) => look.styled_fill(r),
                _ => None,
            }
        });
        let shown = |l: &Layer| l.el.on("showMasterSp") != Some(false);
        let mut inner = String::new();
        if shown(&slide) {
            if let Some(m) = master.as_ref().filter(|_| layout.as_ref().is_none_or(shown)) {
                inner += &page.tree(m, true);
            }
            if let Some(l) = &layout {
                inner += &page.tree(l, true);
            }
        }
        inner += &page.tree(&slide, false);
        if slide.el.child("timing").and_then(|t| t.find("animEffect").or(t.find("anim")).or(t.find("animMotion"))).is_some() {
            said.miss("animations");
        }
        let hidden = if slide.el.on("show") == Some(false) { ", hidden in the show" } else { "" };
        out += &format!("<section class=page data-n={n} data-name=\"slide {n}{hidden}\" style=\"width:{w:.2}px;height:{h:.2}px;background:{}\">{inner}</section>", ground.filter(|g| g != "none").unwrap_or_else(|| "#fff".into()));
    }
    Ok(Drawing::new(out, said))
}

struct Page<'a> {
    zip: &'a Zip<'a>,
    theme: &'a Theme,
    said: &'a Said,
    layout: Option<&'a Layer>,
    master: Option<&'a Layer>,
    general: Option<&'a El>,
    n: usize,
}

/// The kind and number of a placeholder.
fn holder(e: &El) -> Option<(&str, Option<&str>)> {
    let nv = e.kids.iter().find(|k| k.name.starts_with("nv"))?;
    let ph = nv.at("nvPr/ph")?;
    Some((ph.get("type").unwrap_or("body"), ph.get("idx")))
}

fn kind_of(kind: &str) -> &str {
    match kind {
        "ctrTitle" => "title",
        "title" | "dt" | "ftr" | "sldNum" | "hdr" => kind,
        _ => "body",
    }
}

impl<'a> Page<'a> {
    fn look(&self, links: &'a Links) -> Look<'a> {
        Look { zip: self.zip, theme: self.theme, said: self.said, links }
    }

    fn tree(&self, l: &'a Layer, behind: bool) -> String {
        l.el.at("cSld/spTree").map(|t| self.shapes(t, &self.look(&l.links), behind, WHOLE)).unwrap_or_default()
    }

    /// The shapes a placeholder takes after, the nearest first.
    fn before(&self, e: &El) -> Vec<&'a El> {
        let Some((kind, idx)) = holder(e) else { return Vec::new() };
        let among = |l: Option<&'a Layer>| -> Vec<&'a El> { l.and_then(|l| l.el.at("cSld/spTree")).map(|t| t.every("sp")).unwrap_or_default() };
        let first = among(self.layout);
        let near = first.iter().find(|s| idx.is_some() && holder(s).is_some_and(|h| h.1 == idx)).or_else(|| first.iter().find(|s| holder(s).is_some_and(|h| kind_of(h.0) == kind_of(kind)))).copied();
        let kind = near.and_then(holder).map_or(kind, |h| if kind == "body" { h.0 } else { kind });
        let far = among(self.master).into_iter().find(|s| holder(s).is_some_and(|h| kind_of(h.0) == kind_of(kind)));
        near.into_iter().chain(far).collect()
    }

    fn shapes(&self, tree: &El, look: &Look, behind: bool, frame: Frame) -> String {
        let mut out = String::new();
        for e in &tree.kids {
            if e.kids.iter().find(|k| k.name.starts_with("nv")).and_then(|n| n.child("cNvPr")).and_then(|c| c.on("hidden")) == Some(true) {
                continue;
            }
            match e.name.as_str() {
                "grpSp" => out += &self.shapes(e, look, behind, frame.group(e.at("grpSpPr/xfrm"))),
                "sp" | "cxnSp" | "pic" if !(behind && holder(e).is_some()) => {
                    let after = self.before(e);
                    let all: Vec<&El> = std::iter::once(e).chain(after.iter().copied()).collect();
                    let Some(at) = all.iter().find_map(|s| s.at("spPr/xfrm")).and_then(|x| frame.place(x)) else { continue };
                    if e.name == "pic" {
                        if e.find("videoFile").or(e.find("audioFile")).is_some() {
                            self.said.miss("video and sound (their picture only)");
                        }
                        let after: Vec<&El> = after.iter().filter_map(|s| s.child("spPr")).collect();
                        out += &look.picture(e, &after, all.iter().find_map(|s| s.child("style")), at);
                        continue;
                    }
                    let props: Vec<&El> = all.iter().filter_map(|s| s.child("spPr")).collect();
                    out += &look.shape(&props, all.iter().find_map(|s| s.child("style")), at, |inset| self.text(e, &all, look, inset));
                }
                "graphicFrame" => {
                    let Some(at) = e.child("xfrm").and_then(|x| frame.place(x)) else { continue };
                    out += &self.framed_thing(e, look, at);
                }
                "contentPart" => self.said.miss("ink"),
                _ => {}
            }
        }
        out
    }

    /// The styles a shape's text starts from.
    fn lists(&self, kind: Option<&str>) -> Vec<&'a El> {
        let styles = self.master.and_then(|m| m.el.child("txStyles"));
        let list = match kind.map(kind_of) {
            None => return self.general.into_iter().collect(),
            Some("title") => "titleStyle",
            Some("body") => "bodyStyle",
            _ => "otherStyle",
        };
        styles.and_then(|s| s.child(list)).into_iter().collect()
    }

    fn base(&self) -> Style {
        Style::plain(self.theme.named("tx1"), None)
    }

    fn text(&self, e: &El, all: &[&'a El], look: &Look, inset: [f64; 4]) -> String {
        let Some(body) = e.child("txBody").filter(|b| b.every("t").iter().any(|t| !t.words().is_empty())) else { return String::new() };
        let mut lists = self.lists(holder(e).map(|h| h.0));
        lists.extend(all.iter().skip(1).rev().filter_map(|s| s.at("txBody/lstStyle")));
        let over: Option<Color> = all.iter().find_map(|s| s.at("style/fontRef")).and_then(|f| self.theme.color(f, None));
        let bodies: Vec<&El> = all.iter().filter_map(|s| s.at("txBody/bodyPr")).collect();
        if e.at("txBody/bodyPr/prstTxWarp").and_then(|w| w.get("prst")).is_some_and(|p| p != "textNoShape") {
            self.said.miss("bent lettering (drawn straight)");
        }
        framed(&bodies, inset, &paragraphs(look, body, &lists, &self.base(), over, Some(self.n)))
    }

    /// A table, a chart, a diagram or something embedded.
    fn framed_thing(&self, e: &El, look: &Look, at: Place) -> String {
        let Some(data) = e.at("graphic/graphicData") else { return String::new() };
        if let Some(table) = data.child("tbl") {
            return self.table(table, look, at);
        }
        if let Some(c) = data.child("chart") {
            if let Some(drawn) = c.get("r:id").and_then(|id| look.links.to(id)).and_then(|part| chart::draw(look, part, at.w, at.h)) {
                return at.boxed(&drawn);
            }
            self.said.miss("some charts (their place is marked)");
            return look.stand_in(at, "chart");
        }
        if let Some(ids) = data.child("relIds") {
            // PowerPoint keeps a drawing of the diagram beside its data.
            let model = ids.get("r:dm").and_then(|id| look.links.to(id)).and_then(|p| self.zip.tree(p));
            let drawing = model.as_ref().and_then(|m| m.find("dataModelExt")).and_then(|x| x.get("relId")).and_then(|id| look.links.to(id));
            if let Some((part, tree)) = drawing.and_then(|p| Some((p, self.zip.tree(p)?))) {
                let links = self.zip.links(part);
                let own = Look { zip: look.zip, theme: look.theme, said: look.said, links: &links };
                let inner = tree.child("spTree").map(|t| self.shapes(t, &own, false, WHOLE)).unwrap_or_default();
                return at.boxed(&inner);
            }
            self.said.miss("some diagrams (their words are listed in their place)");
            let words = model.map(|m| m.every("t").iter().map(|t| t.words()).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join(" · ")).unwrap_or_default();
            return look.stand_in(at, &format!("diagram: {words}"));
        }
        if let Some(pic) = data.find("pic") {
            return look.picture(pic, &[], None, at);
        }
        self.said.miss("embedded objects (their place is marked)");
        look.stand_in(at, "embedded object")
    }

    fn table(&self, t: &El, look: &Look, at: Place) -> String {
        let props = t.child("tblPr");
        let flag = |k: &str| props.and_then(|p| p.on(k)).unwrap_or(false);
        let id = props.and_then(|p| p.child("tableStyleId")).map(|i| i.words()).unwrap_or_default();
        // The style as the file keeps it, or as Office knows it by its number.
        let kept = self.zip.tree("ppt/tableStyles.xml").and_then(|l| l.children("tblStyle").find(|s| s.get("styleId") == Some(&id)).filter(|s| s.child("wholeTbl").is_some()).cloned());
        let style = kept.or_else(|| props.and_then(|_| table_style(&id))).unwrap_or_default();
        let widths: Vec<f64> = t.child("tblGrid").into_iter().flat_map(|g| g.children("gridCol")).map(|c| c.num("w").unwrap_or(0.) / 9525.).collect();
        let total: f64 = widths.iter().sum();
        let k = if total > 0. { at.w / total } else { 1. };
        let mut out = format!("<table class=tb style=\"width:{:.1}px\"><colgroup>{}</colgroup>", at.w, widths.iter().map(|w| format!("<col style=\"width:{:.2}px\">", w * k)).collect::<String>());
        let rows: Vec<&El> = t.children("tr").collect();
        for (i, row) in rows.iter().enumerate() {
            out += &format!("<tr style=\"height:{:.2}px\">", row.num("h").unwrap_or(0.) / 9525.);
            let cells: Vec<&El> = row.children("tc").collect();
            for (j, c) in cells.iter().enumerate() {
                if c.on("hMerge") == Some(true) || c.on("vMerge") == Some(true) {
                    continue;
                }
                let cp = c.child("tcPr");
                let (first, last) = ((i == 0, j == 0), (i + 1 == rows.len(), j + 1 == cells.len()));
                let mut names = vec!["wholeTbl"];
                if flag("bandRow") && !(flag("firstRow") && first.0) {
                    names.push(if i % 2 == flag("firstRow") as usize { "band1H" } else { "band2H" });
                }
                if flag("bandCol") && !(flag("firstCol") && first.1) {
                    names.push(if j % 2 == flag("firstCol") as usize { "band1V" } else { "band2V" });
                }
                for (on, name) in [(flag("lastCol") && last.1, "lastCol"), (flag("firstCol") && first.1, "firstCol"), (flag("lastRow") && last.0, "lastRow"), (flag("firstRow") && first.0, "firstRow")] {
                    if on {
                        names.push(name);
                    }
                }
                let looks: Vec<&El> = names.iter().filter_map(|n| style.child(n)).collect();
                let cells_look = |k: &str| looks.iter().rev().filter_map(|l| l.child("tcStyle")).find_map(|s| s.child(k));
                let ground = cp.and_then(|p| look.fill(p, None)).or_else(|| cells_look("fill").and_then(|f| look.fill(f, None))).or_else(|| cells_look("fillRef").and_then(|r| look.styled_fill(r)));
                // A border of the whole table is at its rim; one of a row or
                // a column is at every cell of it.
                let styled = |tag: &str| {
                    looks.iter().rev().filter(|l| l.at("tcStyle/tcBdr").is_some()).find_map(|l| {
                        let (whole, borders) = (l.name == "wholeTbl", l.at("tcStyle/tcBdr")?);
                        let (rim, name, between) = match tag {
                            "lnL" => (first.1, "left", "insideV"),
                            "lnR" => (last.1, "right", "insideV"),
                            "lnT" => (first.0, "top", "insideH"),
                            _ => (last.0, "bottom", "insideH"),
                        };
                        let row = matches!(l.name.as_str(), "firstRow" | "lastRow" | "band1H" | "band2H");
                        let own = rim || !whole && row == matches!(tag, "lnT" | "lnB");
                        let b = borders.child(if own { name } else { between })?;
                        Some(look.line(b.child("ln"), b.child("lnRef")))
                    })
                };
                let side = |k: &str, usual: f64| cp.and_then(|p| p.num(k)).unwrap_or(usual) / 9525.;
                let mut lines = String::new();
                for (tag, name) in [("lnL", "left"), ("lnR", "right"), ("lnT", "top"), ("lnB", "bottom")] {
                    let given = cp.and_then(|p| p.child(tag));
                    let line = match given {
                        Some(l) => look.line(Some(l), None),
                        None => styled(tag).flatten(),
                    };
                    if let Some((color, width, dash)) = line {
                        lines += &format!("border-{name}:{:.1}px {} {color};", width.max(1.), if dash.is_empty() { "solid" } else { "dashed" });
                    }
                }
                let mut base = self.base();
                let words = |k: &str| looks.iter().rev().filter_map(|l| l.child("tcTxStyle")).find_map(|t| t.get(k).map(|v| v == "on"));
                base.bold = words("b").unwrap_or(false);
                base.italic = words("i").unwrap_or(false);
                let over = looks.iter().rev().filter_map(|l| l.child("tcTxStyle")).find_map(|t| self.theme.color(t, None));
                if over.is_some() {
                    base.color = over;
                }
                let text = c.child("txBody").map(|b| paragraphs(look, b, &self.lists(None), &base, over, Some(self.n))).unwrap_or_default();
                let stands = match cp.and_then(|p| p.get("anchor")) { Some("ctr") => "middle", Some("b") => "bottom", _ => "top" };
                out += &format!(
                    "<td colspan={} rowspan={} style=\"background:{};{lines}padding:{:.1}px {:.1}px {:.1}px {:.1}px;vertical-align:{stands}\">{text}</td>",
                    c.num("gridSpan").unwrap_or(1.) as u32,
                    c.num("rowSpan").unwrap_or(1.) as u32,
                    ground.unwrap_or_else(|| "none".into()),
                    side("marT", 45_720.),
                    side("marR", 91_440.),
                    side("marB", 45_720.),
                    side("marL", 91_440.),
                );
            }
            out += "</tr>";
        }
        at.boxed(&(out + "</table>"))
    }
}

/// A table style of Office's own that a file only names. Its name is one of
/// a family, in black or in one of the six colors of the theme.
fn table_style(id: &str) -> Option<El> {
    const FAMILIES: [(&str, [&str; 7]); 7] = [
        ("light1", ["9D7B030F", "3B4B98B0", "0E3FDE45", "C083E6E3", "D27102A9", "5FD0F851", "68D230F3"]),
        ("light2", ["7E9639D4", "69012ECD", "72833802", "F2DE63D5", "17292A2E", "5A111915", "912C8C85"]),
        ("light3", ["616DA210", "BC89EF96", "5DA37D80", "8799B23B", "ED083AE6", "BDBED569", "E8B1032C"]),
        ("medium1", ["793D81CF", "B301B821", "9DCAF9ED", "1FECB4D8", "1E171933", "FABFCF23", "10A1B5D5"]),
        ("medium2", ["073A0DAA", "5C22544A", "21E4AEA4", "F5AB1C69", "00A15C55", "7DF18680", "93296810"]),
        ("medium3", ["8EC20E35", "6E25E649", "85BE263C", "EB344D84", "EB9631B5", "74C1A8A3", "2A488322"]),
        ("medium4", ["D7AC3CCA", "69CF1AB2", "8A107856", "0505E3EF", "C4B1156A", "22838BEF", "16D9F66E"]),
    ];
    let short = id.get(1..9)?;
    let (family, n) = match short {
        "2D5ABB26" => return None,
        "5940675A" => ("grid", 0),
        _ => FAMILIES.iter().find_map(|(f, ids)| Some((*f, ids.iter().position(|i| *i == short)?))).unwrap_or(("medium2", 1)),
    };
    let color = |name: &str, more: &str| format!("<a:schemeClr val=\"{name}\">{more}</a:schemeClr>");
    let main = if n == 0 { "tx1".to_string() } else { format!("accent{n}") };
    let main = main.as_str();
    let fill = |c: String| format!("<a:fill><a:solidFill>{c}</a:solidFill></a:fill>");
    let tint = |k: u32| fill(color(main, &format!("<a:tint val=\"{k}000\"/>")));
    let faint = fill(color(main, "<a:alpha val=\"20000\"/>"));
    let line = |sides: &str, w: u32, c: &str| sides.split(' ').filter(|s| !s.is_empty()).map(|s| format!("<a:{s}><a:ln w=\"{w}\"><a:solidFill>{}</a:solidFill></a:ln></a:{s}>", color(c, ""))).collect::<String>();
    let part = |name: &str, bold: bool, ink: &str, lines: String, ground: &str| format!("<a:{name}><a:tcTxStyle{}>{}</a:tcTxStyle><a:tcStyle><a:tcBdr>{lines}</a:tcBdr>{ground}</a:tcStyle></a:{name}>", if bold { " b=\"on\"" } else { "" }, if ink.is_empty() { String::new() } else { color(ink, "") });
    let solid = fill(color(main, ""));
    let (rim, all) = ("left right top bottom", "left right top bottom insideH insideV");
    let (whole, band, head, side) = match family {
        "grid" => (part("wholeTbl", false, "tx1", line(all, 12700, "tx1"), ""), String::new(), String::new(), String::new()),
        "light1" => (part("wholeTbl", false, "tx1", line("top bottom", 12700, main), ""), faint, part("firstRow", true, "tx1", line("bottom", 12700, main), ""), "tx1".into()),
        "light2" => (part("wholeTbl", false, "tx1", line(rim, 12700, main), ""), String::new(), part("firstRow", true, "bg1", String::new(), &solid), "tx1".into()),
        "light3" => (part("wholeTbl", false, "tx1", line(all, 12700, main), ""), faint, part("firstRow", true, main, line("bottom", 25400, main), ""), "tx1".into()),
        "medium1" => (part("wholeTbl", false, "tx1", line("left right top bottom insideH", 12700, main), &fill(color("bg1", ""))), tint(20), part("firstRow", true, "bg1", String::new(), &solid), "tx1".into()),
        "medium3" => (part("wholeTbl", false, "tx1", line("top bottom", 25400, "tx1"), &fill(color("bg1", ""))), fill(color("tx1", "<a:tint val=\"20000\"/>")), part("firstRow", true, "bg1", line("bottom", 25400, "tx1"), &solid), "bg1".into()),
        "medium4" => (part("wholeTbl", false, "tx1", line(all, 12700, main), &tint(20)), tint(40), part("firstRow", true, main, String::new(), &tint(20)), "tx1".into()),
        _ => (part("wholeTbl", false, "tx1", line(all, 12700, "bg1"), &tint(20)), tint(40), part("firstRow", true, "bg1", line("bottom", 38100, "bg1"), &solid), "bg1".into()),
    };
    let ground = if side == "bg1" { solid.as_str() } else { "" };
    let sides = if side.is_empty() { String::new() } else { part("firstCol", true, &side, String::new(), ground) + &part("lastCol", true, &side, String::new(), ground) + &part("lastRow", true, &side, line("top", 38100, if side == "bg1" { "bg1" } else { main }), ground) };
    let band = if band.is_empty() { band } else { format!("<a:band1H><a:tcStyle><a:tcBdr/>{band}</a:tcStyle></a:band1H>") };
    Some(El::parse(&format!("<a:tblStyle>{whole}{band}{sides}{head}</a:tblStyle>")))
}
