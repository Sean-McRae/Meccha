//! Charts, drawn from the numbers they keep: kind, values, colors, names and
//! legend are the file's; where axes, marks and labels stand is Meccha's own.

use crate::look::{css, font, lighter, Color, Look};
use crate::number;
use crate::xml::{html, El};

struct Series {
    name: String,
    names: Vec<String>,
    values: Vec<Option<f64>>,
    across: Vec<Option<f64>>,
    color: Color,
    points: Vec<(usize, Color)>,
    labels: Option<Labels>,
    line: Option<f64>,
    marks: bool,
    smooth: bool,
    second: bool,
}

#[derive(Clone)]
struct Labels {
    value: bool,
    part: bool,
    name: bool,
    format: Option<String>,
    size: Option<f64>,
    ink: Option<Color>,
    bold: bool,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Bar { lying: bool },
    Line,
    Area,
    Pie { hole: f64 },
    Dots { lines: bool },
}

struct Group {
    kind: Kind,
    stacked: bool,
    full: bool,
    gap: f64,
    overlap: f64,
    series: Vec<Series>,
}

/// The numbers or words a series keeps of a range.
fn kept(el: Option<&El>) -> Vec<Option<String>> {
    let Some(el) = el else { return Vec::new() };
    let Some(cache) = ["numCache", "strCache", "numLit", "strLit"].iter().find_map(|n| el.find(n)).or_else(|| el.find("lvl")) else { return Vec::new() };
    let count = cache.child("ptCount").or(el.find("ptCount")).and_then(|c| c.num("val")).unwrap_or(0.).clamp(0., 20_000.) as usize;
    let mut out = vec![None; count];
    for p in cache.children("pt") {
        if let Some(i) = p.num("idx").map(|i| i as usize).filter(|i| *i < 20_000) {
            if i >= out.len() {
                out.resize(i + 1, None);
            }
            out[i] = p.child("v").map(El::words);
        }
    }
    out
}

fn numbers(el: Option<&El>) -> Vec<Option<f64>> {
    kept(el).into_iter().map(|v| v.and_then(|v| v.trim().parse().ok()).filter(|v: &f64| v.is_finite())).collect()
}

fn code_of(el: Option<&El>) -> Option<String> {
    el.and_then(|e| e.find("formatCode")).map(El::words).filter(|c| !c.is_empty())
}

fn val<'a>(el: &'a El, name: &str) -> Option<&'a str> {
    el.child(name).map(|e| e.get("val").unwrap_or("1"))
}

fn yes(el: &El, name: &str) -> bool {
    val(el, name).is_some_and(|v| v != "0" && v != "false")
}

/// Steps of an axis that read well, and its ends.
fn steps(lo: f64, hi: f64, given: (Option<f64>, Option<f64>, Option<f64>), room: f64) -> (f64, f64, f64) {
    let (mut lo, mut hi) = (lo.min(hi), hi.max(lo));
    if lo >= 0. && (lo < hi * 5. / 6. || lo == hi) {
        lo = 0.;
    }
    if hi <= 0. && (hi > lo * 5. / 6. || lo == hi) {
        hi = 0.;
    }
    if hi <= lo {
        hi = lo + 1.;
    }
    let (min, max) = (given.0.unwrap_or(lo), given.1.unwrap_or(hi));
    let raw = ((max - min).abs() / (room / 38.).clamp(2., 10.)).max(1e-12);
    let ten = 10f64.powf(raw.log10().floor());
    let step = given.2.filter(|s| *s > 0. && (max - min) / s < 200.).unwrap_or_else(|| ten * [1., 2., 5., 10.].into_iter().find(|m| m * ten >= raw * 0.999).unwrap_or(10.));
    let low = given.0.unwrap_or_else(|| (min / step + 1e-9).floor() * step);
    let mut high = given.1.unwrap_or_else(|| (max / step - 1e-9).ceil() * step);
    if given.1.is_none() && hi > 0. && high - hi < step * 0.05 {
        high += step;
    }
    (low, if high > low { high } else { low + step }, step)
}

struct Pen {
    out: String,
    face: String,
    size: f64,
    ink: Color,
    bold: bool,
}

impl Pen {
    fn text(&mut self, x: f64, y: f64, text: &str, at: &str, size: f64, more: &str) {
        let ink = if more.contains("fill=") { String::new() } else { format!("fill=\"{}\"", css(self.ink)) };
        let bold = if self.bold && !more.contains("font-weight") { " font-weight=700" } else { "" };
        self.out += &format!("<text x={x:.1} y={y:.1} text-anchor={at} font-size={size:.1} {ink}{bold} {more}>{}</text>", html(text));
    }

    /// Write as `el` says from here on; answers how it was before.
    fn take(&mut self, look: &Look, el: Option<&El>) -> (f64, Color, bool) {
        let was = (self.size, self.ink, self.bold);
        if let Some(r) = el.and_then(|e| e.child("txPr")).and_then(|t| t.find("defRPr")) {
            self.size = r.num("sz").map_or(self.size, |s| s / 75.);
            self.ink = r.child("solidFill").and_then(|f| look.theme.color(f, None)).unwrap_or(self.ink);
            self.bold = r.on("b").unwrap_or(self.bold);
        }
        was
    }

    fn back(&mut self, was: (f64, Color, bool)) {
        (self.size, self.ink, self.bold) = was;
    }

    fn wide(&self, text: &str) -> f64 {
        text.chars().map(|c| if "il.,:;|!' ".contains(c) { 0.28 } else if c.is_uppercase() || "mw%".contains(c) { 0.66 } else { 0.51 }).sum::<f64>() * self.size
    }
}

pub fn draw(look: &Look, part: &str, w: f64, h: f64) -> Option<String> {
    let root = look.zip.tree(part)?;
    let own = look.zip.links(part);
    let look = &Look { zip: look.zip, theme: look.theme, said: look.said, links: &own };
    let chart = root.child("chart")?;
    let plot = chart.child("plotArea")?;
    let axes: Vec<&El> = plot.kids.iter().filter(|k| k.name.ends_with("Ax")).collect();
    let axis_of = |g: &El, value: bool| g.children("axId").find_map(|id| axes.iter().find(|a| (a.name == "valAx") == value && a.child("axId").and_then(|i| i.get("val")) == id.get("val")).copied());
    let first_value = plot.kids.iter().filter(|k| k.name.ends_with("Chart")).find_map(|g| axis_of(g, true));
    let mut groups = Vec::new();
    let mut count = 0usize;
    let style = (val(&root, "style").and_then(|v| v.parse::<usize>().ok()).unwrap_or(2).max(1) - 1) % 100 % 8;
    for g in plot.kids.iter().filter(|k| k.name.ends_with("Chart")) {
        let flat = g.name.replace("3D", "");
        let kind = match flat.as_str() {
            "barChart" => Kind::Bar { lying: val(g, "barDir") == Some("bar") },
            "lineChart" => Kind::Line,
            "areaChart" => Kind::Area,
            "pieChart" | "ofPieChart" => Kind::Pie { hole: 0. },
            "doughnutChart" => Kind::Pie { hole: g.child("holeSize").and_then(|s| s.num("val")).unwrap_or(50.) / 100. },
            "scatterChart" => Kind::Dots { lines: val(g, "scatterStyle") != Some("lineMarker") || g.every("spPr").iter().any(|p| p.child("ln").is_some_and(|l| l.child("noFill").is_none())) },
            _ => return None,
        };
        if flat != g.name {
            look.said.miss("depth of 3D charts (drawn flat)");
        }
        let grouping = val(g, "grouping").unwrap_or("standard");
        let axis = axis_of(g, true);
        let second = match (first_value, axis) { (Some(a), Some(b)) => !std::ptr::eq(a, b), _ => false };
        let labels = |el: &El| -> Option<Labels> {
            let d = el.child("dLbls")?;
            let r = d.child("txPr").and_then(|t| t.find("defRPr"));
            let l = Labels {
                value: yes(d, "showVal"),
                part: yes(d, "showPercent"),
                name: yes(d, "showCatName"),
                format: d.child("numFmt").and_then(|n| n.get("formatCode")).map(str::to_string),
                size: r.and_then(|r| r.num("sz")).map(|s| s / 75.),
                ink: r.and_then(|r| r.child("solidFill")).and_then(|f| look.theme.color(f, None)),
                bold: r.and_then(|r| r.on("b")).unwrap_or(false),
            };
            (l.value || l.part || l.name).then_some(l)
        };
        let whole = labels(g);
        let mut series = Vec::new();
        let varies = matches!(kind, Kind::Pie { .. }) || matches!(kind, Kind::Bar { .. }) && val(g, "varyColors") != Some("0") && g.children("ser").count() == 1;
        // How many colors are needed: from dark to light of one, in most styles.
        let many = if varies { g.children("ser").map(|s| s.child("val").map_or(0, |v| numbers(Some(v)).len())).max().unwrap_or(0) } else { plot.every("ser").len() };
        for s in g.children("ser") {
            let idx = s.child("idx").and_then(|i| i.num("val")).unwrap_or(count as f64) as usize;
            count += 1;
            let accent = |i: usize| {
                let mix = |c: Color, k: f64| if k < 0. { look.theme.shaded(c, 1. + k) } else { look.theme.tinted(c, 1. - k) };
                if style == 0 {
                    let c = look.theme.named("tx1").unwrap_or([0., 0., 0., 1.]);
                    return mix(c, 1. - [0.885, 0.55, 0.78, 0.925, 0.7, 0.3][i % 6]);
                }
                if style > 1 {
                    let c = look.theme.named(&format!("accent{}", style - 1)).unwrap_or([68., 114., 196., 1.]);
                    return mix(c, -0.7 + 1.4 * (i + 1) as f64 / (many.max(i + 1) + 1) as f64);
                }
                let c = look.theme.named(&format!("accent{}", i % 6 + 1)).unwrap_or([68., 114., 196., 1.]);
                match i / 6 % 4 { 0 => c, 1 => lighter(c, |l| l * 0.6), 2 => lighter(c, |l| l * 0.8 + 0.2), _ => lighter(c, |l| l * 0.8) }
            };
            let props = s.child("spPr");
            let fill = |p: Option<&El>| p.and_then(|p| p.child("solidFill").or(p.child("gradFill").and_then(|g| g.find("gs")))).and_then(|f| look.theme.color(f, None));
            let stroke = |p: Option<&El>| p.and_then(|p| p.child("ln")).and_then(|l| l.child("solidFill")).and_then(|f| look.theme.color(f, None));
            let lined = matches!(kind, Kind::Line | Kind::Dots { .. });
            let mark_fill = s.child("marker").and_then(|m| fill(m.child("spPr")));
            let color = if lined { stroke(props).or(mark_fill) } else { fill(props) }.unwrap_or_else(|| accent(idx));
            let mut points: Vec<(usize, Color)> = s.children("dPt").filter_map(|p| Some((p.child("idx")?.num("val")? as usize, fill(p.child("spPr"))?))).collect();
            let values = numbers(s.child("val").or(s.child("yVal")));
            if varies && fill(props).is_none() {
                for i in 0..values.len() {
                    if !points.iter().any(|p| p.0 == i) {
                        points.push((i, accent(i)));
                    }
                }
            }
            let cats = s.child("cat").or(s.child("xVal"));
            let across = numbers(cats);
            let code = code_of(cats).unwrap_or_default();
            let names = kept(cats).into_iter().enumerate().map(|(i, n)| match across.get(i).copied().flatten() { Some(v) if !code.is_empty() => number::write(&code, v).text, _ => n.unwrap_or_default() }).collect();
            let line = props.and_then(|p| p.child("ln"));
            let symbol = s.at("marker/symbol").and_then(|m| m.get("val"));
            series.push(Series {
                name: s.child("tx").map(|t| kept(Some(t)).into_iter().flatten().next().or_else(|| t.child("v").map(El::words)).unwrap_or_default()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Series{}", idx + 1)),
                names,
                values,
                across,
                color,
                points,
                labels: s.child("dLbls").map_or(whole.clone(), |_| labels(s)).map(|mut l| {
                    l.format = l.format.or_else(|| code_of(s.child("val").or(s.child("yVal"))));
                    l
                }),
                line: if line.is_some_and(|l| l.child("noFill").is_some()) || kind == (Kind::Dots { lines: false }) { None } else { Some(line.and_then(|l| l.num("w")).map_or(2.5, |w| w / 9525.)) },
                marks: match symbol { Some("none") => false, Some(_) => true, None => matches!(kind, Kind::Dots { .. }) || kind == Kind::Line && yes(g, "marker") },
                smooth: yes(s, "smooth"),
                second,
            });
        }
        groups.push(Group {
            kind,
            stacked: grouping.ends_with("tacked"),
            full: grouping == "percentStacked",
            gap: g.child("gapWidth").and_then(|v| v.num("val")).unwrap_or(150.) / 100.,
            overlap: g.child("overlap").and_then(|v| v.num("val")).unwrap_or(0.) / 100.,
            series,
        });
    }
    if groups.iter().all(|g| g.series.iter().all(|s| s.values.iter().flatten().next().is_none())) {
        return None;
    }

    let words = root.at("txPr/p/pPr/defRPr");
    let size_of = |el: Option<&El>, usual: f64| el.and_then(|e| e.find("defRPr").or(e.find("rPr"))).and_then(|r| r.num("sz")).map_or(usual, |s| s / 75.);
    let size = words.and_then(|r| r.num("sz")).map_or(13.3, |s| s / 75.);
    let ink = words.and_then(|r| r.child("solidFill")).and_then(|f| look.theme.color(f, None)).or_else(|| look.theme.named("tx1")).unwrap_or([0., 0., 0., 1.]);
    let mut pen = Pen { out: String::new(), face: words.and_then(|r| r.child("latin")).and_then(|l| l.get("typeface")).map_or(look.theme.minor.clone(), |f| look.theme.font(f)), size, ink, bold: words.and_then(|r| r.on("b")).unwrap_or(false) };
    let ground = root.child("spPr").and_then(|p| look.fill(p, None)).filter(|f| f != "none");
    let (mut left, mut top, mut right, mut bottom) = (10., 8., w - 10., h - 8.);

    // The title: what is written, or the one series' name.
    let title = chart.child("title");
    let auto = !yes(chart, "autoTitleDeleted");
    let written = title.map(|t| t.every("p").iter().map(|p| p.every("t").iter().map(|t| t.words()).collect::<String>()).collect::<Vec<_>>()).filter(|t| t.iter().any(|l| !l.is_empty())).or_else(|| (auto && count == 1).then(|| vec![groups.iter().flat_map(|g| &g.series).next().map(|s| s.name.clone()).unwrap_or_default()]));
    if let Some(lines) = written {
        let t = size_of(title, size * 1.2);
        let ink = title.and_then(|e| e.find("defRPr").or(e.find("rPr"))).and_then(|r| r.child("solidFill")).and_then(|f| look.theme.color(f, None)).unwrap_or(ink);
        let bold = title.and_then(|e| e.find("rPr").or(e.find("defRPr"))).and_then(|r| r.on("b")).unwrap_or(true);
        for line in lines {
            pen.text(w / 2., top + t, &line, "middle", t, &format!("fill=\"{}\" font-weight={}", css(ink), if bold { 700 } else { 400 }));
            top += t * 1.25;
        }
        top += 4.;
    }

    // The legend.
    let pie = groups.iter().any(|g| matches!(g.kind, Kind::Pie { .. }));
    let lying = groups.iter().any(|g| g.kind == Kind::Bar { lying: true });
    if let Some(l) = chart.child("legend") {
        let mut entries: Vec<(String, Color, bool)> = Vec::new();
        for g in &groups {
            for s in &g.series {
                if pie {
                    if entries.is_empty() {
                        entries = s.names.iter().enumerate().map(|(i, n)| (n.clone(), s.points.iter().find(|p| p.0 == i).map_or(s.color, |p| p.1), false)).collect();
                    }
                } else {
                    entries.push((s.name.clone(), s.color, matches!(g.kind, Kind::Line)));
                }
            }
        }
        let gone: Vec<usize> = l.children("legendEntry").filter(|e| yes(e, "delete")).filter_map(|e| e.child("idx")?.num("val")).map(|i| i as usize).collect();
        let entries: Vec<_> = entries.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, e)| e).collect();
        let place = val(l, "legendPos").unwrap_or("r");
        let was = pen.take(look, Some(l));
        let size = pen.size;
        let high = size * 1.45;
        let mark = |pen: &mut Pen, x: f64, y: f64, (name, color, line): &(String, Color, bool)| {
            pen.out += &if *line { format!("<path d=\"M{x:.1} {0:.1}h{1:.1}\" stroke=\"{2}\" stroke-width=2.5 />", y - size * 0.32, size, css(*color)) } else { format!("<rect x={x:.1} y={:.1} width={1:.1} height={1:.1} fill=\"{2}\"/>", y - size * 0.62, size * 0.6, css(*color)) };
            pen.text(x + size * if *line { 1.25 } else { 0.85 }, y, name, "start", size, "");
        };
        if place == "t" || place == "b" {
            let wide: Vec<f64> = entries.iter().map(|e| pen.wide(&e.0) + size * 2.1).collect();
            let mut rows: Vec<(f64, Vec<usize>)> = vec![(0., Vec::new())];
            for (i, w) in wide.iter().enumerate() {
                if rows.last().unwrap().0 + w > right - left && !rows.last().unwrap().1.is_empty() {
                    rows.push((0., Vec::new()));
                }
                let r = rows.last_mut().unwrap();
                r.0 += w;
                r.1.push(i);
            }
            let start = if place == "t" { top } else { bottom - rows.len() as f64 * high };
            for (n, (total, row)) in rows.iter().enumerate() {
                let mut x = (w - total) / 2. + size * 0.5;
                for i in row {
                    mark(&mut pen, x, start + (n as f64 + 0.8) * high, &entries[*i]);
                    x += wide[*i];
                }
            }
            if place == "t" { top = start + rows.len() as f64 * high + 4. } else { bottom = start - 4. }
        } else {
            let wide = (entries.iter().map(|e| pen.wide(&e.0)).fold(0., f64::max) + size * 1.9).min(w * 0.45);
            let x = if place == "l" { left } else { right - wide };
            let mut y = ((top + bottom - entries.len() as f64 * high) / 2.).max(top) + size;
            for e in &entries {
                mark(&mut pen, x + size * 0.4, y, e);
                y += high;
            }
            if place == "l" { left += wide + 6. } else { right -= wide + 6. }
        }
        pen.back(was);
    }

    if pie {
        rounds(&mut pen, &groups, (left, top, right, bottom));
    } else {
        // The names of the axes stand outside their numbers.
        let mut cat = plot.kids.iter().filter(|k| k.name.ends_with("Chart")).find_map(|g| axis_of(g, false));
        // Dots have two axes of numbers; the one below stands for the names.
        let mut upright = first_value;
        if groups.iter().any(|g| matches!(g.kind, Kind::Dots { .. })) && cat.is_none() {
            let stands = |a: &&&El| matches!(val(a, "axPos"), Some("l" | "r"));
            upright = axes.iter().find(stands).copied();
            cat = axes.iter().find(|a| !stands(a)).copied();
        }
        for (axis, below) in [(cat, !lying), (upright, lying)] {
            let Some(t) = axis.filter(|a| !yes(a, "delete")).and_then(|a| a.child("title")) else { continue };
            let words: String = t.every("t").iter().map(|t| t.words()).collect();
            let s = size_of(Some(t), size);
            let ink = t.find("defRPr").or(t.find("rPr")).and_then(|r| r.child("solidFill")).and_then(|f| look.theme.color(f, None)).map(|c| format!("fill=\"{}\" ", css(c))).unwrap_or_default();
            if below {
                pen.text((left + right) / 2., bottom - s * 0.25, &words, "middle", s, &ink);
                bottom -= s * 1.5;
            } else {
                let (x, y) = (left + s * 0.8, (top + bottom) / 2.);
                pen.text(x, y, &words, "middle", s, &format!("{ink}transform=\"rotate(-90 {x:.1} {y:.1})\""));
                left += s * 1.5;
            }
        }
        let second = plot.kids.iter().filter(|k| k.name.ends_with("Chart")).filter_map(|g| axis_of(g, true)).find(|a| first_value.is_some_and(|f| !std::ptr::eq(f, *a)));
        crossed(&mut pen, look, &groups, [upright, second.filter(|_| cat.is_none_or(|c| c.name != "valAx"))], cat, lying, (left, top, right, bottom));
    }
    let face = font(look.said, &pen.face);
    look.said.miss("charts exactly as Office draws them (kind, numbers, colors and names are the file's; axis steps and places of labels are not)");
    Some(format!("<svg class=g viewBox=\"0 0 {w:.1} {h:.1}\" style=\"background:{};font-family:{face}\" fill=\"{}\">{}</svg>", ground.unwrap_or_else(|| "none".into()), css(pen.ink), pen.out))
}

/// Pies and rings.
fn rounds(pen: &mut Pen, groups: &[Group], (l, t, r, b): (f64, f64, f64, f64)) {
    let (cx, cy) = ((l + r) / 2., (t + b) / 2.);
    let outer = ((r - l).min(b - t) / 2. * 0.94).max(1.);
    for g in groups {
        let Kind::Pie { hole } = g.kind else { continue };
        let ring = outer * (1. - hole) / g.series.len().max(1) as f64;
        for (n, s) in g.series.iter().enumerate().take(if hole > 0. { 50 } else { 1 }) {
            let (r0, r1) = if hole > 0. { (outer * hole + ring * n as f64, outer * hole + ring * (n + 1) as f64) } else { (0., outer) };
            let total: f64 = s.values.iter().flatten().map(|v| v.abs()).sum();
            let mut a = -std::f64::consts::FRAC_PI_2;
            for (i, v) in s.values.iter().enumerate() {
                let part = v.unwrap_or(0.).abs() / total.max(1e-12);
                if part <= 0. {
                    continue;
                }
                let e = a + part.min(0.99999) * std::f64::consts::TAU;
                let p = |r: f64, a: f64| format!("{:.2} {:.2}", cx + r * a.cos(), cy + r * a.sin());
                let big = (part > 0.5) as u8;
                let color = s.points.iter().find(|p| p.0 == i).map_or(s.color, |p| p.1);
                pen.out += &format!("<path d=\"M{}A{r1:.2} {r1:.2} 0 {big} 1 {}L{}A{r0:.2} {r0:.2} 0 {big} 0 {}Z\" fill=\"{}\" stroke=\"#fff\" stroke-width=1.2 />", p(r1, a), p(r1, e), p(r0, e), p(r0, a), css(color));
                if let Some(lb) = &s.labels {
                    let mut words = Vec::new();
                    if lb.name {
                        words.push(s.names.get(i).cloned().unwrap_or_default());
                    }
                    if lb.value {
                        words.push(number::write(lb.format.as_deref().filter(|_| !lb.part).unwrap_or("General"), v.unwrap_or(0.)).text);
                    }
                    if lb.part {
                        words.push(format!("{:.0}%", part * 100.));
                    }
                    let (m, at) = ((a + e) / 2., if hole > 0. { (r0 + r1) / 2. } else { r1 * 0.68 });
                    let dark = color[0] * 0.3 + color[1] * 0.59 + color[2] * 0.11 < 150.;
                    let size = lb.size.unwrap_or(pen.size);
                    let ink = lb.ink.map_or_else(|| if dark { "#fff" } else { "#222" }.to_string(), css);
                    pen.text(cx + at * m.cos(), cy + at * m.sin() + size * 0.35, &words.join(" "), "middle", size, &format!("fill=\"{ink}\"{}", if lb.bold { " font-weight=700" } else { "" }));
                }
                a = e;
            }
        }
    }
}

/// Bars, lines, areas and dots over a pair of axes.
fn crossed(pen: &mut Pen, look: &Look, groups: &[Group], value: [Option<&El>; 2], cat: Option<&El>, lying: bool, (mut l, mut t, mut r, mut b): (f64, f64, f64, f64)) {
    let was = pen.take(look, value[0]);
    let size = pen.size;
    pen.back(was);
    let was = pen.take(look, cat);
    let names_size = pen.size;
    pen.back(was);
    let dots = groups.iter().any(|g| matches!(g.kind, Kind::Dots { .. }));
    let slots = groups.iter().flat_map(|g| &g.series).map(|s| s.values.len().max(s.names.len())).max().unwrap_or(0).max(1);
    let names = groups.iter().flat_map(|g| &g.series).map(|s| &s.names).find(|n| !n.is_empty()).cloned().unwrap_or_default();
    // From the sums of a stack, or the values themselves.
    let reach = |second: bool| {
        let (mut lo, mut hi) = (f64::MAX, f64::MIN);
        for g in groups.iter().filter(|g| g.series.iter().any(|s| s.second == second)) {
            if g.full {
                (lo, hi) = (lo.min(if g.series.iter().any(|s| s.values.iter().flatten().any(|v| *v < 0.)) { -1. } else { 0. }), 1.);
            } else if g.stacked {
                for i in 0..slots {
                    let at = |s: &Series| s.values.get(i).copied().flatten().unwrap_or(0.);
                    lo = lo.min(g.series.iter().map(at).filter(|v| *v < 0.).sum::<f64>());
                    hi = hi.max(g.series.iter().map(at).filter(|v| *v > 0.).sum::<f64>());
                }
            } else {
                for v in g.series.iter().flat_map(|s| s.values.iter().flatten()) {
                    (lo, hi) = (lo.min(*v), hi.max(*v));
                }
            }
            if matches!(g.kind, Kind::Bar { .. } | Kind::Area) {
                (lo, hi) = (lo.min(0.), hi.max(0.));
            }
        }
        if lo > hi { (0., 1.) } else { (lo, hi) }
    };
    let given = |a: Option<&El>| {
        let of = |p: &str| a.and_then(|a| a.at(p)).and_then(|e| e.num("val"));
        (of("scaling/min"), of("scaling/max"), of("majorUnit"))
    };
    let shown = |a: Option<&El>| a.is_some_and(|a| !yes(a, "delete") && val(a, "tickLblPos") != Some("none"));
    let backward = |a: Option<&El>| a.and_then(|a| a.at("scaling/orientation")).and_then(|o| o.get("val")) == Some("maxMin");
    let room = if lying { r - l } else { b - t };
    let scales = [false, true].map(|s| {
        let (lo, hi) = reach(s);
        steps(lo, hi, given(value[s as usize]), room * 20. / size.max(if lying { 20. } else { 12. }))
    });
    let full = groups.iter().any(|g| g.full);
    let codes = [0, 1].map(|i: usize| {
        let f = value[i].and_then(|a| a.child("numFmt"));
        let linked = f.is_none_or(|f| f.on("sourceLinked") == Some(true));
        let own = f.and_then(|f| f.get("formatCode")).filter(|c| !c.is_empty()).unwrap_or("General").to_string();
        let series = groups.iter().flat_map(|g| &g.series).filter(|s| s.second == (i == 1)).find_map(|s| s.labels.as_ref()?.format.clone());
        if full { "0%".into() } else if linked && own == "General" { series.unwrap_or(own) } else { own }
    });
    let label = |i: usize, v: f64| {
        let v = if v.abs() < scales[i].2 * 1e-6 { 0. } else { v };
        let w = number::write(&codes[i], v);
        w.left + &w.text
    };
    let ticks = |i: usize| -> Vec<f64> {
        let (lo, hi, st) = scales[i];
        (0..=((hi - lo) / st + 1e-6) as usize).map(|n| lo + n as f64 * st).collect()
    };
    let wide = |i: usize, pen: &Pen| ticks(i).iter().map(|v| pen.wide(&label(i, *v))).fold(0., f64::max) * size / pen.size;
    let longest = names.iter().map(|n| pen.wide(n)).fold(0., f64::max) * names_size / pen.size;
    let mut leaning = false;
    if lying {
        if shown(cat) {
            l += longest.min((r - l) * 0.4) + 8.;
        }
        if shown(value[0]) {
            b -= size * 1.5;
        }
        r -= wide(0, pen) / 2.;
    } else {
        if shown(value[0]) {
            l += wide(0, pen) + 8.;
        }
        if value[1].is_some() && shown(value[1]) {
            r -= wide(1, pen) + 8.;
        }
        if shown(cat) {
            leaning = !dots && longest > (r - l) / slots as f64 * 1.9 && slots <= 40;
            b -= if leaning { (longest * 0.72).min((b - t) * 0.4) + names_size * 0.6 } else { names_size * 1.6 };
        }
        t += size * 0.4;
    }
    if r - l < 10. || b - t < 10. {
        return;
    }
    // Lines are as the file says, else in the color of the text.
    let ruled = |e: Option<&El>, usual: Color| match e.and_then(|e| e.child("spPr")).and_then(|p| p.child("ln")) {
        Some(ln) => look.line(Some(ln), None).map(|l| l.0).or_else(|| (ln.child("noFill").is_none()).then(|| css(usual))).unwrap_or_else(|| "none".into()),
        None => css(usual),
    };
    let plain = look.theme.named("tx1").unwrap_or([0., 0., 0., 1.]);
    let rail = ruled(value[0].and_then(|a| a.child("majorGridlines")), plain);
    let was = pen.take(look, value[0]);
    let place = |i: usize, v: f64| {
        let (lo, hi, _) = scales[i];
        let k = (v - lo) / (hi - lo);
        let k = if backward(value[i]) { 1. - k } else { k };
        if lying { l + k * (r - l) } else { b - k * (b - t) }
    };
    for i in 0..2 {
        if value[i].is_none() && i == 1 {
            continue;
        }
        for v in ticks(i) {
            let p = place(i, v);
            if i == 0 && value[0].is_some_and(|a| a.child("majorGridlines").is_some()) {
                pen.out += &if lying { format!("<path d=\"M{p:.1} {t:.1}V{b:.1}\" stroke=\"{rail}\"/>") } else { format!("<path d=\"M{l:.1} {p:.1}H{r:.1}\" stroke=\"{rail}\"/>") };
            }
            if shown(value[i]) {
                let word = label(i, v);
                if lying {
                    pen.text(p, b + size * 1.2, &word, "middle", size, "");
                } else if i == 0 {
                    pen.text(l - 6., p + size * 0.35, &word, "end", size, "");
                } else {
                    pen.text(r + 6., p + size * 0.35, &word, "start", size, "");
                }
            }
        }
    }
    let axis_line = ruled(cat, plain);
    pen.back(was);

    if dots {
        let xs: Vec<f64> = groups.iter().flat_map(|g| &g.series).flat_map(|s| s.values.iter().enumerate().map(|(i, _)| s.across.get(i).copied().flatten().unwrap_or(i as f64 + 1.))).collect();
        let (lo, hi, st) = steps(xs.iter().copied().fold(f64::MAX, f64::min), xs.iter().copied().fold(f64::MIN, f64::max), given(cat), r - l);
        let x_of = |x: f64| l + (x - lo) / (hi - lo) * (r - l);
        for n in 0..=((hi - lo) / st + 1e-6) as usize {
            let v = lo + n as f64 * st;
            pen.text(x_of(v), b + names_size * 1.2, &number::general((v / st).round() * st), "middle", names_size, "");
        }
        pen.out += &format!("<path d=\"M{l:.1} {b:.1}H{r:.1}\" stroke=\"{axis_line}\"/>");
        for s in groups.iter().flat_map(|g| &g.series) {
            let pts: Vec<(f64, f64)> = s.values.iter().enumerate().filter_map(|(i, y)| Some((x_of(s.across.get(i).copied().flatten().unwrap_or(i as f64 + 1.)), place(0, (*y)?)))).collect();
            stroke(pen, s, &[pts]);
        }
        return;
    }

    let span = if lying { b - t } else { r - l } / slots as f64;
    let turned = backward(cat);
    // Lines and areas on their own begin and end at the edge if the file says so.
    let edge = value[0].and_then(|a| val(a, "crossBetween")) == Some("midCat") && slots > 1;
    let mid = |i: usize| {
        let k = if edge { i as f64 / (slots - 1) as f64 } else { (i as f64 + 0.5) / slots as f64 };
        if lying { if turned { t + k * (b - t) } else { b - k * (b - t) } } else if turned { r - k * (r - l) } else { l + k * (r - l) }
    };
    for g in groups {
        let bars = g.series.len().max(1) as f64;
        let across = if g.stacked { 1. } else { bars - (bars - 1.) * g.overlap };
        let thick = span / (across + g.gap);
        let mut sums = vec![(0f64, 0f64); slots];
        let was = (pen.size, pen.ink, pen.bold);
        let totals: Vec<f64> = (0..slots).map(|i| g.series.iter().filter_map(|s| s.values.get(i).copied().flatten()).map(f64::abs).sum()).collect();
        let mut under: Vec<Option<f64>> = vec![None; slots];
        for (n, s) in g.series.iter().enumerate() {
            let axis = s.second as usize;
            if let Some(l) = &s.labels {
                pen.back((l.size.unwrap_or(was.0), l.ink.unwrap_or(was.1), l.bold || was.2));
            }
            let size = pen.size;
            let mut runs: Vec<Vec<(f64, f64)>> = vec![Vec::new()];
            let mut floor: Vec<(f64, f64)> = Vec::new();
            for i in 0..slots {
                let Some(raw) = s.values.get(i).copied().flatten() else {
                    if g.kind != Kind::Area {
                        runs.push(Vec::new());
                    }
                    continue;
                };
                let v = if g.full && totals[i] > 0. { raw / totals[i] } else { raw };
                let (from, to) = if g.stacked {
                    let sum = if v < 0. { &mut sums[i].0 } else { &mut sums[i].1 };
                    let from = *sum;
                    *sum += v;
                    (from, *sum)
                } else {
                    (0f64.clamp(scales[axis].0, scales[axis].1), v)
                };
                let (p0, p1, m) = (place(axis, from), place(axis, to), mid(i));
                match g.kind {
                    Kind::Bar { .. } => {
                        let k = if g.stacked { 0. } else { n as f64 * thick * (1. - g.overlap) };
                        let start = m - thick * across / 2. + if lying && !turned { thick * across - k - thick } else { k };
                        let color = s.points.iter().find(|p| p.0 == i).map_or(s.color, |p| p.1);
                        let (a, z) = (p0.min(p1), (p0 - p1).abs());
                        pen.out += &if lying { format!("<rect x={a:.1} y={start:.1} width={z:.1} height={thick:.1} fill=\"{}\"/>", css(color)) } else { format!("<rect x={start:.1} y={a:.1} width={thick:.1} height={z:.1} fill=\"{}\"/>", css(color)) };
                        if let Some(lb) = &s.labels {
                            let word = number::write(lb.format.as_deref().unwrap_or("General"), raw).text;
                            let c = start + thick / 2.;
                            let dark = color[0] * 0.3 + color[1] * 0.59 + color[2] * 0.11 < 150.;
                            let inside = if g.stacked && lb.ink.is_none() { format!("fill=\"{}\"", if dark { "#fff" } else { "#222" }) } else { String::new() };
                            match (lying, g.stacked) {
                                (true, true) => pen.text((p0 + p1) / 2., c + size * 0.35, &word, "middle", size, &inside),
                                (true, false) => pen.text(p1 + if v < 0. { -4. } else { 4. }, c + size * 0.35, &word, if v < 0. { "end" } else { "start" }, size, ""),
                                (false, true) => pen.text(c, (p0 + p1) / 2. + size * 0.35, &word, "middle", size, &inside),
                                (false, false) => pen.text(c, if v < 0. { p1 + size } else { p1 - 4. }, &word, "middle", size, ""),
                            }
                        }
                    }
                    _ => {
                        runs.last_mut().unwrap().push((m, p1));
                        floor.push((m, under[i].unwrap_or(place(axis, 0f64.clamp(scales[axis].0, scales[axis].1)))));
                        if g.stacked {
                            under[i] = Some(p1);
                        }
                        if let Some(lb) = s.labels.as_ref().filter(|_| g.kind == Kind::Line) {
                            let word = number::write(lb.format.as_deref().unwrap_or("General"), raw).text;
                            pen.text(m, p1 - 7., &word, "middle", size, "");
                        }
                    }
                }
            }
            match g.kind {
                Kind::Line => stroke(pen, s, &runs),
                Kind::Area => {
                    let list: Vec<String> = runs.concat().iter().chain(floor.iter().rev()).map(|(x, y)| format!("{x:.1} {y:.1}")).collect();
                    pen.out += &format!("<path d=\"M{}Z\" fill=\"{}\"/>", list.join("L"), css(s.color));
                }
                _ => {}
            }
            pen.back(was);
        }
    }
    let zero = place(0, 0f64.clamp(scales[0].0, scales[0].1));
    pen.out += &if lying { format!("<path d=\"M{zero:.1} {t:.1}V{b:.1}\" stroke=\"{axis_line}\"/>") } else { format!("<path d=\"M{l:.1} {zero:.1}H{r:.1}\" stroke=\"{axis_line}\"/>") };
    if shown(cat) {
        let was = pen.take(look, cat);
        let size = names_size;
        let room = if lying { size * 1.2 } else if leaning { size * 1.2 } else { longest + size * 0.6 };
        let each = (room / span).ceil().max(1.) as usize;
        for (i, name) in names.iter().enumerate().take(slots).step_by(if leaning || lying { each } else { (names.iter().map(|n| pen.wide(n)).sum::<f64>() / slots as f64 / span).ceil().max(1.) as usize }) {
            let m = mid(i);
            if lying {
                pen.text(l - 6., m + size * 0.35, name, "end", size, "");
            } else if leaning {
                let y = b + size * 0.9;
                pen.text(m, y, name, "end", size, &format!("transform=\"rotate(-45 {m:.1} {y:.1})\""));
            } else {
                // A long name goes on in further lines.
                let most = span * 0.96;
                let mut lines: Vec<String> = vec![String::new()];
                for word in name.split_whitespace() {
                    let last = lines.last_mut().unwrap();
                    if last.is_empty() || pen.wide(last) + pen.wide(word) + size * 0.28 <= most {
                        *last = format!("{last} {word}").trim().to_string();
                    } else {
                        lines.push(word.to_string());
                    }
                }
                for (n, line) in lines.iter().enumerate().take(2) {
                    pen.text(m, b + size * (1.2 + n as f64 * 1.1), line, "middle", size, "");
                }
            }
        }
        pen.back(was);
    }
}

fn stroke(pen: &mut Pen, s: &Series, runs: &[Vec<(f64, f64)>]) {
    let color = css(s.color);
    if let Some(wide) = s.line {
        for run in runs.iter().filter(|r| r.len() > 1) {
            let mut d = format!("M{:.1} {:.1}", run[0].0, run[0].1);
            for i in 1..run.len() {
                let (a, b) = (run[i - 1], run[i]);
                if s.smooth {
                    let (p, n) = (run[i.saturating_sub(2)], run[(i + 1).min(run.len() - 1)]);
                    d += &format!("C{:.1} {:.1} {:.1} {:.1} {:.1} {:.1}", a.0 + (b.0 - p.0) / 6., a.1 + (b.1 - p.1) / 6., b.0 - (n.0 - a.0) / 6., b.1 - (n.1 - a.1) / 6., b.0, b.1);
                } else {
                    d += &format!("L{:.1} {:.1}", b.0, b.1);
                }
            }
            pen.out += &format!("<path d=\"{d}\" fill=none stroke=\"{color}\" stroke-width={wide:.1} stroke-linejoin=round stroke-linecap=round />");
        }
    }
    if s.marks {
        for (x, y) in runs.iter().flatten() {
            pen.out += &format!("<circle cx={x:.1} cy={y:.1} r=3.6 fill=\"{color}\"/>");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_axis_has_steps_that_read_well() {
        assert_eq!(steps(3., 97., (None, None, None), 300.), (0., 100., 20.));
        assert_eq!(steps(0., 100., (None, None, None), 300.), (0., 120., 20.));
        assert_eq!(steps(-4., 9., (None, Some(10.), Some(5.)), 300.), (-5., 10., 5.));
        let (lo, hi, _) = steps(980., 1000., (None, None, None), 300.);
        assert!(lo > 900. && hi >= 1000., "values far from nothing keep their own ends");
        assert!(steps(0., 0., (None, None, None), 300.).1 > 0.);
    }
}
