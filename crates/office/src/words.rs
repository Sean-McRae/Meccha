//! The text of slides, drawings and charts: paragraphs with their lists.

use crate::look::{count_as, css, font, line_height, px, symbol, Color, Look};
use crate::xml::{html, El};

#[derive(Clone)]
enum Gap {
    Part(f64),
    Points(f64),
}

#[derive(Clone, PartialEq)]
enum Bullet {
    Sign(String),
    Count(String, usize),
}

/// How a paragraph and its runs look, gathered from the master down.
#[derive(Clone, Default)]
pub struct Style {
    pub size: Option<f64>,
    pub bold: bool,
    pub italic: bool,
    pub color: Option<Color>,
    pub font: Option<String>,
    under: bool,
    struck: bool,
    caps: Option<String>,
    raised: f64,
    apart: f64,
    marked: Option<Color>,
    pub align: Option<String>,
    left: f64,
    first: f64,
    right: f64,
    bullet: Option<Bullet>,
    bullet_color: Option<Color>,
    bullet_font: Option<String>,
    bullet_size: f64,
    before: Option<Gap>,
    after: Option<Gap>,
    lines: Option<Gap>,
    tabs: Vec<(f64, String)>,
    ltr: Option<bool>,
}

fn gap(el: &El) -> Option<Gap> {
    let k = el.kids.iter().find(|k| !k.name.is_empty())?;
    let v = k.num("val")?;
    // Newer files write a percentage as "90%".
    let part = if k.get("val").is_some_and(|v| v.ends_with('%')) { v / 100. } else { v / 1e5 };
    Some(if k.name == "spcPts" { Gap::Points(v / 100.) } else { Gap::Part(part) })
}

impl Style {
    /// Plain text in this color.
    pub fn plain(color: Option<Color>, size: Option<f64>) -> Style {
        Style { color, size, ..Style::default() }
    }

    pub fn paragraph(&mut self, look: &Look, p: &El) {
        if let Some(a) = p.get("algn") {
            self.align = Some(a.into());
        }
        self.left = p.num("marL").map_or(self.left, px);
        self.right = p.num("marR").map_or(self.right, px);
        self.first = p.num("indent").map_or(self.first, px);
        if let Some(r) = p.on("rtl") {
            self.ltr = Some(!r);
        }
        for k in &p.kids {
            match k.name.as_str() {
                "buNone" => self.bullet = None,
                "buChar" => self.bullet = Some(Bullet::Sign(k.get("char").unwrap_or("•").into())),
                "buAutoNum" => self.bullet = Some(Bullet::Count(k.get("type").unwrap_or("arabicPeriod").into(), k.num("startAt").unwrap_or(1.) as usize)),
                "buBlip" => self.bullet = Some(Bullet::Sign("•".into())),
                "buClr" => self.bullet_color = look.theme.color(k, None),
                "buClrTx" => self.bullet_color = None,
                "buFont" => self.bullet_font = k.get("typeface").map(|f| look.theme.font(f)),
                "buSzPct" => self.bullet_size = k.num("val").map_or(1., |v| if v > 1000. { v / 1e5 } else { v / 100. }),
                "spcBef" => self.before = gap(k),
                "spcAft" => self.after = gap(k),
                "lnSpc" => self.lines = gap(k),
                "tabLst" => self.tabs = k.children("tab").filter_map(|t| Some((px(t.num("pos")?), t.get("algn").unwrap_or("l").to_string()))).collect(),
                _ => {}
            }
        }
        if let Some(r) = p.child("defRPr") {
            self.run(look, r);
        }
    }

    pub fn run(&mut self, look: &Look, r: &El) {
        self.size = r.num("sz").map(|s| s / 100.).or(self.size);
        self.bold = r.on("b").unwrap_or(self.bold);
        self.italic = r.on("i").unwrap_or(self.italic);
        self.under = r.on("u").unwrap_or(self.under);
        self.struck = r.get("strike").map_or(self.struck, |s| s != "noStrike");
        self.caps = r.get("cap").map(str::to_string).or(self.caps.take());
        self.raised = r.num("baseline").map_or(self.raised, |v| v / 1e5);
        self.apart = r.num("spc").map_or(self.apart, |v| v / 100.);
        if let Some(c) = r.child("solidFill").and_then(|f| look.theme.color(f, None)).or_else(|| r.child("gradFill").and_then(|g| g.find("gs")).and_then(|g| look.theme.color(g, None))) {
            self.color = Some(c);
        }
        if let Some(c) = r.child("highlight").and_then(|f| look.theme.color(f, None)) {
            self.marked = Some(c);
        }
        if let Some(f) = r.child("latin").and_then(|l| l.get("typeface")).filter(|f| !f.is_empty()) {
            self.font = Some(look.theme.font(f));
        }
        if r.child("hlinkClick").is_some() {
            self.under = true;
            self.color = look.theme.named("hlink").or(self.color);
        }
    }

    fn css(&self, look: &Look, scale: f64) -> String {
        let size = self.size.unwrap_or(18.) * scale * if self.raised != 0. { 0.66 } else { 1. };
        let mut s = format!("font-size:{size:.2}pt;font-family:{};color:{}", font(look.said, self.font.as_deref().unwrap_or(&look.theme.minor)), css(self.color.unwrap_or([0., 0., 0., 1.])));
        let mut add = |on: bool, what: &str| {
            if on {
                s.push(';');
                s.push_str(what);
            }
        };
        add(self.bold, "font-weight:700");
        add(self.italic, "font-style:italic");
        add(self.under && !self.struck, "text-decoration:underline");
        add(self.struck, "text-decoration:line-through");
        add(self.caps.as_deref() == Some("all"), "text-transform:uppercase");
        add(self.caps.as_deref() == Some("small"), "font-variant:small-caps");
        if self.raised != 0. {
            add(true, &format!("position:relative;top:{:.2}em", -self.raised * 1.3));
        }
        if self.apart != 0. {
            add(true, &format!("letter-spacing:{:.2}pt", self.apart));
        }
        if let Some(c) = self.marked {
            add(true, &format!("background:{}", css(c)));
        }
        s
    }
}

/// The paragraphs of `body`. `lists` hold the styles by level from the
/// farthest to the nearest, `base` what is under them all, `over` what a
/// shape's own style says; `number` is the slide's.
pub fn paragraphs(look: &Look, body: &El, lists: &[&El], base: &Style, over: Option<Color>, number: Option<usize>) -> String {
    let fit = body.child("bodyPr").and_then(|b| b.child("normAutofit"));
    let part = |k: &str| fit.and_then(|f| f.num(k)).map(|v| if v > 100. { v / 1e5 } else { v / 100. });
    let scale = part("fontScale").unwrap_or(1.);
    let tighter = part("lnSpcReduction").unwrap_or(0.);
    let own = body.child("lstStyle");
    let all: Vec<&El> = body.children("p").collect();
    let mut counts: Vec<(usize, String)> = vec![(0, String::new()); 10];
    let mut out = String::new();
    for (i, p) in all.iter().enumerate() {
        let props = p.child("pPr");
        let level = props.and_then(|g| g.num("lvl")).unwrap_or(0.).clamp(0., 8.) as usize;
        let mut st = base.clone();
        for list in lists.iter().copied().chain(own) {
            if let Some(d) = list.child("defPPr") {
                st.paragraph(look, d);
            }
            if let Some(l) = list.child(&format!("lvl{}pPr", level + 1)) {
                st.paragraph(look, l);
            }
        }
        if over.is_some() {
            st.color = over;
        }
        if let Some(g) = props {
            st.paragraph(look, g);
        }
        let mut runs = String::new();
        let (mut large, mut tabs, mut wrote) = (0f64, false, false);
        let mut face = String::new();
        for r in &p.kids {
            let mut s = st.clone();
            if let Some(rp) = r.child("rPr") {
                s.run(look, rp);
            }
            match r.name.as_str() {
                "br" => runs += &format!("<br style=\"{}\">", s.css(look, scale)),
                "r" | "fld" => {
                    let text = match (r.get("type"), number) {
                        (Some("slidenum"), Some(n)) => n.to_string(),
                        _ => r.children("t").map(El::words).collect::<String>(),
                    };
                    large = large.max(s.size.unwrap_or(18.) * scale);
                    face = s.font.clone().unwrap_or_else(|| look.theme.minor.clone());
                    wrote |= !text.is_empty();
                    tabs |= text.contains('\t');
                    let text = html(&text).replace("_x000B_", "<br>").replace('\u{b}', "<br>").replace('\n', "<br>").replace('\t', "<i class=t></i>");
                    runs += &format!("<span style=\"{}\">{text}</span>", s.css(look, scale));
                }
                "m" | "oMath" | "oMathPara" => {
                    look.said.miss("formulas (as plain text)");
                    runs += &format!("<span style=\"{}\">{}</span>", s.css(look, scale), html(&r.words()));
                    wrote = true;
                }
                _ => {}
            }
        }
        if large == 0. {
            let mut s = st.clone();
            if let Some(e) = p.child("endParaRPr") {
                s.run(look, e);
            }
            large = s.size.unwrap_or(18.) * scale;
            face = s.font.unwrap_or_else(|| look.theme.minor.clone());
        }
        let points = |g: &Option<Gap>| match g {
            Some(Gap::Part(v)) => large * 1.2 * v,
            Some(Gap::Points(v)) => v * scale.min(1.),
            None => 0.,
        };
        let high = match st.lines {
            Some(Gap::Points(v)) => format!("{:.2}pt", v),
            Some(Gap::Part(v)) if (v - tighter - 1.).abs() > 0.001 => format!("{:.3}", (v - tighter) * line_height(&face)),
            None if tighter > 0. => format!("{:.3}", (1. - tighter) * line_height(&face)),
            _ => "normal".into(),
        };
        let mut label = String::new();
        match (&st.bullet, wrote) {
            (Some(b), true) => {
                let text = match b {
                    Bullet::Sign(s) => symbol(s, st.bullet_font.as_deref().unwrap_or("")),
                    Bullet::Count(how, start) => {
                        let c = &mut counts[level];
                        if c.1 != *how {
                            *c = (start - 1.min(*start), how.clone());
                        }
                        c.0 += 1;
                        let n = count_as(c.0, how.trim_end_matches("Period").trim_end_matches("ParenR").trim_end_matches("ParenBoth").trim_end_matches("Plain"));
                        if how.ends_with("ParenBoth") { format!("({n})") } else if how.ends_with("ParenR") { format!("{n})") } else if how.ends_with("Plain") { n } else { format!("{n}.") }
                    }
                };
                let color = st.bullet_color.or_else(|| p.child("r").and_then(|r| r.child("rPr")).and_then(|r| r.child("solidFill")).and_then(|f| look.theme.color(f, None))).or(st.color).unwrap_or([0., 0., 0., 1.]);
                let size = if st.bullet_size > 0. { st.bullet_size } else { 1. } * large;
                label = format!("<span style=\"display:inline-block;text-indent:0;min-width:{:.2}px;font-size:{size:.2}pt;font-family:{};color:{}\">{}</span>", (-st.first).max(0.), font(look.said, st.font.as_deref().unwrap_or(&look.theme.minor)), css(color), html(&text));
            }
            _ if wrote => counts[level] = (0, String::new()),
            _ => {}
        }
        // What is deeper starts from one again.
        if wrote {
            counts[level + 1..].iter_mut().for_each(|c| *c = (0, String::new()));
        }
        let stops = if tabs { format!(" data-t=\"{}\" data-d=96", st.tabs.iter().map(|(at, a)| format!("{at:.1}:{a}:")).collect::<Vec<_>>().join(",")) } else { String::new() };
        out += &format!(
            "<div class=p{stops} style=\"text-align:{};margin:{:.2}pt {:.2}px {:.2}pt {:.2}px;text-indent:{:.2}px;font-size:{large:.2}pt;font-family:{};line-height:{high}{}\">{label}{}</div>",
            match st.align.as_deref() { Some("ctr") => "center", Some("r") => "right", Some("just" | "dist") => "justify", _ => "left" },
            if i == 0 { 0. } else { points(&st.before) },
            st.right,
            if i + 1 == all.len() { 0. } else { points(&st.after) },
            st.left,
            if label.is_empty() && st.bullet.is_none() || !label.is_empty() { st.first } else { 0. },
            font(look.said, &face),
            if st.ltr == Some(false) { ";direction:rtl" } else { "" },
            // A break at the end is followed by a line, even an empty one.
            if runs.is_empty() || p.kids.iter().rev().find(|k| matches!(k.name.as_str(), "r" | "fld" | "br")).is_some_and(|k| k.name == "br") { runs + "&#8203;" } else { runs },
        );
    }
    out
}

/// The text of a shape in its frame: margins, where it stands, how it turns.
/// `bodies` are the frames it takes after, the nearest first.
pub fn framed(bodies: &[&El], inset: [f64; 4], text: &str) -> String {
    let first = |k: &str| bodies.iter().find_map(|b| b.get(k));
    let side = |k: &str, usual: f64| px(first(k).and_then(|v| v.parse().ok()).unwrap_or(usual));
    let pad = [side("lIns", 91_440.) + inset[0], side("tIns", 45_720.) + inset[1], side("rIns", 91_440.) + inset[2], side("bIns", 45_720.) + inset[3]];
    let turn = match first("vert") {
        Some("vert" | "eaVert") => "writing-mode:vertical-rl;",
        Some("vert270") => "writing-mode:vertical-rl;transform:rotate(180deg);",
        Some("wordArtVert") => "writing-mode:vertical-rl;text-orientation:upright;",
        _ => "",
    };
    let columns = first("numCol").and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 1).map(|n| format!("columns:{n};column-gap:{:.1}px;", side("spcCol", 0.))).unwrap_or_default();
    let stands = match first("anchor") { Some("ctr") => "center", Some("b") => "flex-end", _ => "flex-start" };
    let wide = if first("wrap") == Some("none") { "white-space:nowrap;" } else { "" };
    let middle = if first("anchorCtr") == Some("1") { "align-items:center;" } else { "" };
    format!("<div class=x style=\"justify-content:{stands};{middle}padding:{:.2}px {:.2}px {:.2}px {:.2}px;{turn}{wide}\"><div style=\"{}{columns}\">{text}</div></div>", pad[1], pad[2], pad[3], pad[0], if middle.is_empty() { "width:100%;" } else { "" })
}
