//! Numbers as a spreadsheet's formats write them.

/// The format behind a number of Office's own.
pub fn builtin(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 | 6 => "$#,##0_);($#,##0)",
        7 | 8 => "$#,##0.00_);($#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 | 38 => "#,##0_);(#,##0)",
        39 | 40 => "#,##0.00_);(#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

/// A value written out: its text, the color its format gives it, and what
/// stands at the left edge of the cell (a currency sign before a gap).
#[derive(Debug, PartialEq, Default)]
pub struct Written {
    pub text: String,
    pub color: Option<&'static str>,
    pub left: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Piece {
    Text(String),
    /// 0, # or ?
    Digit(char),
    Point,
    Comma,
    Percent,
    Slash,
    Power(bool),
    Date(String),
    /// Hours, minutes or seconds that go past a day.
    Elapsed(char, usize),
    Half(bool),
    Fill,
    Whole,
    General,
}

struct Section {
    pieces: Vec<Piece>,
    color: Option<&'static str>,
    when: Option<(String, f64)>,
}

fn section(code: &str) -> Section {
    let c: Vec<char> = code.chars().collect();
    let mut s = Section { pieces: Vec::new(), color: None, when: None };
    let mut i = 0;
    let text = |s: &mut Section, t: &str| match s.pieces.last_mut() {
        Some(Piece::Text(l)) => l.push_str(t),
        _ => s.pieces.push(Piece::Text(t.into())),
    };
    while i < c.len() {
        let ch = c[i];
        let low = ch.to_ascii_lowercase();
        let run = c[i..].iter().take_while(|x| x.to_ascii_lowercase() == low).count();
        let rest: String = c[i..].iter().take(7).collect::<String>().to_ascii_lowercase();
        match ch {
            '"' => {
                let end = c[i + 1..].iter().position(|x| *x == '"').map_or(c.len(), |e| i + 1 + e);
                text(&mut s, &c[i + 1..end].iter().collect::<String>());
                i = end + 1;
                continue;
            }
            '\\' | '!' => {
                text(&mut s, &c.get(i + 1).map(|x| x.to_string()).unwrap_or_default());
                i += 2;
                continue;
            }
            '_' => {
                text(&mut s, "\u{2002}");
                i += 2;
                continue;
            }
            '*' => {
                s.pieces.push(Piece::Fill);
                i += 2;
                continue;
            }
            '[' => {
                let end = c[i..].iter().position(|x| *x == ']').map_or(c.len() - 1, |e| i + e);
                let inside: String = c[i + 1..end].iter().collect();
                let l = inside.to_ascii_lowercase();
                if let Some(sign) = inside.strip_prefix('$') {
                    text(&mut s, sign.split('-').next().unwrap_or(""));
                } else if !l.is_empty() && (l.chars().all(|x| x == 'h') || l.chars().all(|x| x == 'm') || l.chars().all(|x| x == 's')) {
                    s.pieces.push(Piece::Elapsed(l.chars().next().unwrap(), l.len()));
                } else if l.starts_with(['<', '>', '=']) {
                    let split = l.find(|x: char| !"<>=".contains(x)).unwrap_or(l.len());
                    s.when = l[split..].parse().ok().map(|n| (l[..split].to_string(), n));
                } else {
                    s.color = match l.as_str() {
                        "red" => Some("#ff0000"),
                        "blue" => Some("#0000ff"),
                        "green" => Some("#00ff00"),
                        "black" => Some("#000000"),
                        "white" => Some("#ffffff"),
                        "yellow" => Some("#ffff00"),
                        "magenta" => Some("#ff00ff"),
                        "cyan" => Some("#00ffff"),
                        "color10" => Some("#008000"),
                        "color3" => Some("#ff0000"),
                        _ => s.color,
                    };
                }
                i = end + 1;
                continue;
            }
            '0' | '#' | '?' => s.pieces.push(Piece::Digit(ch)),
            '.' => s.pieces.push(Piece::Point),
            ',' => s.pieces.push(Piece::Comma),
            '%' => s.pieces.push(Piece::Percent),
            '@' => s.pieces.push(Piece::Whole),
            '/' if s.pieces.iter().any(|p| matches!(p, Piece::Digit(_))) => s.pieces.push(Piece::Slash),
            'E' | 'e' if matches!(c.get(i + 1), Some('+' | '-')) => {
                s.pieces.push(Piece::Power(c[i + 1] == '+'));
                i += 2;
                continue;
            }
            _ if rest.starts_with("general") => {
                s.pieces.push(Piece::General);
                i += 7;
                continue;
            }
            _ if rest.starts_with("am/pm") => {
                s.pieces.push(Piece::Half(true));
                i += 5;
                continue;
            }
            _ if rest.starts_with("a/p") => {
                s.pieces.push(Piece::Half(false));
                i += 3;
                continue;
            }
            _ if "ymdhs".contains(low) => {
                s.pieces.push(Piece::Date(low.to_string().repeat(run)));
                i += run;
                continue;
            }
            _ => text(&mut s, &ch.to_string()),
        }
        i += 1;
    }
    s
}

/// The sections of a format, split where a `;` is not in quotes.
fn sections(code: &str) -> Vec<Section> {
    let (mut out, mut from, mut quoted, mut skip) = (Vec::new(), 0, false, false);
    for (i, c) in code.char_indices() {
        if skip {
            skip = false;
            continue;
        }
        match c {
            '"' => quoted = !quoted,
            '\\' if !quoted => skip = true,
            ';' if !quoted => {
                out.push(section(&code[from..i]));
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(section(&code[from..]));
    out
}

/// A number as a cell without a format shows it.
pub fn general(v: f64) -> String {
    if v == 0. {
        return "0".into();
    }
    let size = v.abs();
    if !(1e-9..1e11).contains(&size) {
        let t = format!("{v:.5e}");
        let (m, e) = t.split_once('e').unwrap_or((&t, "0"));
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let whole = size.log10().floor().max(0.) as usize + 1;
    let t = format!("{v:.0$}", 10usize.saturating_sub(whole));
    if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t }
}

/// Day, month and year of a day counted from 1900.
fn day_of(serial: i64) -> (i64, u32, u32, u32) {
    // Days since 1970; the count has a 29 February 1900 that never was.
    let days = serial - 25_569 + if serial < 60 { 1 } else { 0 };
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = ((doy - (153 * mp + 2) / 5 + 1) as u32, if mp < 10 { mp + 3 } else { mp - 9 } as u32);
    (yoe + era * 400 + (m <= 2) as i64, m, d, (serial - 1).rem_euclid(7) as u32)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn dated(pieces: &[Piece], v: f64) -> String {
    let small = pieces.iter().position(|p| matches!(p, Piece::Date(d) if d.starts_with('s')) || matches!(p, Piece::Elapsed('s', _))).map_or(0, |i| pieces[i..].iter().skip_while(|p| !matches!(p, Piece::Point)).skip(1).take_while(|p| matches!(p, Piece::Digit(_))).count());
    let step = 86_400. * 10f64.powi(small as i32);
    let all = (v * step).round() / step;
    let (day, part) = (all.floor(), all - all.floor());
    let seconds = (part * step).round() / 10f64.powi(small as i32);
    let (y, mo, d, wd) = day_of(day as i64);
    let (h, mi, s) = ((seconds / 3600.) as u32, (seconds / 60.) as u32 % 60, seconds % 60.);
    let half = pieces.iter().any(|p| matches!(p, Piece::Half(_)));
    let clock = |i: usize| {
        // An m beside hours or seconds is minutes.
        let near = |p: Option<&Piece>, c: char| matches!(p, Some(Piece::Date(d)) if d.starts_with(c)) || matches!(p, Some(Piece::Elapsed(e, _)) if *e == c);
        let is = |p: &&Piece| matches!(p, Piece::Date(_) | Piece::Elapsed(..));
        near(pieces[..i].iter().rev().find(is), 'h') || near(pieces[i + 1..].iter().find(is), 's')
    };
    let mut out = String::new();
    let mut after = false;
    for (i, p) in pieces.iter().enumerate() {
        match p {
            Piece::Date(f) => {
                let n = f.len();
                let two = |v: u32| if n > 1 { format!("{v:02}") } else { v.to_string() };
                out += &match f.chars().next().unwrap() {
                    'y' if n > 2 => format!("{y:04}"),
                    'y' => format!("{:02}", y.rem_euclid(100)),
                    'm' if n <= 2 && clock(i) => two(mi),
                    'm' => match n {
                        1 | 2 => two(mo),
                        3 => MONTHS[mo as usize - 1][..3].into(),
                        5 => MONTHS[mo as usize - 1][..1].into(),
                        _ => MONTHS[mo as usize - 1].into(),
                    },
                    'd' => match n {
                        1 | 2 => two(d),
                        3 => DAYS[wd as usize][..3].into(),
                        _ => DAYS[wd as usize].into(),
                    },
                    'h' => two(if half { (h + 11) % 12 + 1 } else { h }),
                    _ => two(s as u32),
                };
                after = f.starts_with('s');
            }
            Piece::Elapsed(c, n) => {
                let v = match c {
                    'h' => day * 24. + h as f64,
                    'm' => day * 1440. + (h * 60 + mi) as f64,
                    _ => day * 86_400. + seconds.floor(),
                };
                out += &format!("{v:0n$}", n = *n);
                after = *c == 's';
            }
            Piece::Half(long) => out += match (h < 12, long) { (true, true) => "AM", (false, true) => "PM", (true, _) => "A", _ => "P" },
            Piece::Point if after && small > 0 => out += &format!("{:.1$}", s.fract(), small)[1..],
            Piece::Digit(_) => {}
            Piece::Text(t) => out += t,
            Piece::Slash => out.push('/'),
            Piece::Point => out.push('.'),
            Piece::Comma => out.push(','),
            _ => {}
        }
    }
    out
}

/// The nearest fraction whose lower number has at most this many digits.
fn fraction(v: f64, digits: usize) -> (u64, u64) {
    let most = 10u64.pow(digits.clamp(1, 4) as u32) - 1;
    (1..=most).map(|d| ((v * d as f64).round() as u64, d)).min_by(|a, b| (v - a.0 as f64 / a.1 as f64).abs().total_cmp(&(v - b.0 as f64 / b.1 as f64).abs())).unwrap_or((0, 1))
}

fn counted(pieces: &[Piece], v: f64) -> (String, String) {
    let percent = pieces.iter().filter(|p| matches!(p, Piece::Percent)).count() as i32;
    let last = pieces.iter().rposition(|p| matches!(p, Piece::Digit(_)));
    // Commas after the last digit divide by a thousand each.
    let thousands = last.map_or(0, |l| pieces[l + 1..].iter().take_while(|p| matches!(p, Piece::Comma)).count()) as i32;
    let point = pieces.iter().position(|p| matches!(p, Piece::Point));
    let slash = pieces.iter().position(|p| matches!(p, Piece::Slash));
    let power = pieces.iter().position(|p| matches!(p, Piece::Power(_)));
    let before = |i: usize| point.is_none_or(|p| i < p) && power.is_none_or(|p| i < p);
    let grouped = last.is_some_and(|l| pieces[..l].iter().enumerate().any(|(i, p)| matches!(p, Piece::Comma) && before(i) && pieces[..i].iter().any(|q| matches!(q, Piece::Digit(_)))));
    let v = v * 100f64.powi(percent) / 1000f64.powi(thousands);
    let places: Vec<char> = point.map(|p| pieces[p + 1..].iter().enumerate().filter(|(i, _)| power.is_none_or(|e| p + 1 + i < e)).filter_map(|(_, q)| if let Piece::Digit(c) = q { Some(*c) } else { None }).collect()).unwrap_or_default();
    let wholes: Vec<char> = pieces.iter().enumerate().filter(|(i, _)| before(*i)).filter_map(|(_, q)| if let Piece::Digit(c) = q { Some(*c) } else { None }).collect();
    let (mut mantissa, mut exponent) = (v, 0);
    if power.is_some() && v != 0. {
        let wide = wholes.len().max(1) as i32;
        exponent = (v.abs().log10().floor() as i32).div_euclid(wide) * wide;
        mantissa = v / 10f64.powi(exponent);
    }
    let mut spare = (String::new(), String::new());
    if let Some(s) = slash {
        let upper = pieces[..s].iter().rev().take_while(|p| matches!(p, Piece::Digit(_))).count();
        let whole = wholes.len() > pieces[s + 1..].iter().filter(|p| matches!(p, Piece::Digit(_))).count() + upper;
        let base = if whole { mantissa.floor() } else { 0. };
        let (mut a, b) = fraction(mantissa - base, pieces[s + 1..].iter().filter(|p| matches!(p, Piece::Digit(_))).count());
        let mut base = base;
        if whole && a == b {
            base += 1.;
            a = 0;
        }
        let front = if whole && (base != 0. || a == 0) { format!("{base} ") } else { String::new() };
        spare.0 = if a == 0 { front.trim_end().to_string() } else { format!("{front}{a}/{b}") };
        return (spare.0, spare.1);
    }
    let text = format!("{:.*}", places.len(), mantissa);
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let least = wholes.iter().skip_while(|c| **c == '#').count();
    let mut int = if int == "0" && !wholes.contains(&'0') { String::new() } else { int.to_string() };
    while int.len() < least {
        int.insert(0, if wholes[wholes.len() - 1 - int.len()] == '?' { '\u{2007}' } else { '0' });
    }
    if grouped {
        let mut wide = String::new();
        for (i, c) in int.chars().enumerate() {
            if i > 0 && (int.chars().count() - i) % 3 == 0 {
                wide.push(',');
            }
            wide.push(c);
        }
        int = wide;
    }
    let mut frac: Vec<char> = frac.chars().collect();
    for i in (0..frac.len()).rev() {
        match (frac[i], places[i]) {
            ('0', '#') => {
                frac.pop();
            }
            ('0', '?') => frac[i] = '\u{2007}',
            _ => break,
        }
    }
    // The digits go where the first digit stands; text between them stays.
    let (mut out, mut left, mut put) = (String::new(), String::new(), false);
    let mut given = 0;
    let plain = pieces.iter().skip_while(|p| !matches!(p, Piece::Digit(_))).take_while(|p| !matches!(p, Piece::Point | Piece::Power(_))).all(|p| !matches!(p, Piece::Text(_))) || grouped;
    let digits: Vec<char> = int.chars().collect();
    for (i, p) in pieces.iter().enumerate() {
        match p {
            Piece::Text(t) => out += t,
            Piece::Percent => out.push('%'),
            Piece::Fill => {
                left = std::mem::take(&mut out);
            }
            Piece::Digit(_) if before(i) => {
                if plain {
                    if !put {
                        out += &int;
                    }
                } else {
                    // Phone numbers and the like: digit by digit.
                    let rest = wholes.len() - given;
                    let upto = digits.len().saturating_sub(rest - 1);
                    let from = if given == 0 { 0 } else { digits.len().saturating_sub(rest) };
                    out.extend(digits.get(from..upto.max(from)).unwrap_or(&[]));
                    given += 1;
                }
                put = true;
            }
            Piece::Point if Some(i) == point => {
                if !put && wholes.is_empty() {
                    out += &int;
                }
                if !places.is_empty() && frac.is_empty() && places.iter().all(|c| *c == '#') {
                    out.push('.');
                } else {
                    out.push('.');
                    out.extend(&frac);
                }
            }
            Piece::Power(plus) => out += &format!("E{}{:02}", if exponent < 0 { "-" } else if *plus { "+" } else { "" }, exponent.abs()),
            Piece::General => out += &general(v),
            _ => {}
        }
    }
    (out, left)
}

/// Whether a format writes dates or times.
pub fn is_date(code: &str) -> bool {
    sections(code).first().is_some_and(|s| s.pieces.iter().any(|p| matches!(p, Piece::Date(_) | Piece::Elapsed(..))))
}

pub fn write(code: &str, v: f64) -> Written {
    let all = sections(code);
    let fits = |s: &Section| s.when.as_ref().map(|(how, n)| match how.as_str() { "<" => v < *n, "<=" => v <= *n, ">" => v > *n, ">=" => v >= *n, "<>" => v != *n, _ => v == *n });
    let texts = |s: &Section| s.pieces.iter().any(|p| matches!(p, Piece::Whole));
    let count = if all.len() == 4 || all.len() > 1 && texts(all.last().unwrap()) { all.len() - 1 } else { all.len() };
    let at = match all[..count.max(1)].iter().position(|s| fits(s) == Some(true)) {
        Some(i) => i,
        None if all[0].when.is_some() => (0..count).find(|i| all[*i].when.is_none()).unwrap_or(0),
        None if v < 0. && count > 1 => 1,
        None if v == 0. && count > 2 => 2,
        None => 0,
    };
    let s = &all[at];
    // A section of its own for less than nothing writes no minus itself.
    let only_below = s.when.as_ref().is_some_and(|(how, n)| how.starts_with('<') && how != "<>" && *n <= 0.);
    let minus = v < 0. && (at == 0 || s.when.is_some()) && !only_below;
    let size = v.abs();
    if s.pieces.iter().any(|p| matches!(p, Piece::Date(_) | Piece::Elapsed(..) | Piece::Half(_))) {
        // No day is before the first; Office fills such a cell with signs.
        return Written { text: if v < 0. { "########".into() } else { dated(&s.pieces, size) }, color: s.color, left: String::new() };
    }
    if s.pieces.is_empty() {
        return Written { text: if code.is_empty() { general(v) } else { String::new() }, color: s.color, left: String::new() };
    }
    if texts(s) {
        return Written { text: general(v), color: s.color, left: String::new() };
    }
    let (text, left) = counted(&s.pieces, size);
    let nothing = !text.chars().any(|c| ('1'..='9').contains(&c));
    Written { text: if minus && !nothing { format!("-{text}") } else { text }, color: s.color, left }
}

/// Text in a cell whose format has a place for it.
pub fn write_text(code: &str, t: &str) -> String {
    match sections(code).iter().rev().find(|s| s.pieces.iter().any(|p| matches!(p, Piece::Whole))) {
        Some(s) => s.pieces.iter().map(|p| match p { Piece::Whole => t.to_string(), Piece::Text(x) => x.clone(), _ => String::new() }).collect(),
        None => t.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(code: &str, v: f64) -> String {
        let w = write(code, v);
        format!("{}{}", w.left, w.text).replace(['\u{2002}', '\u{2007}'], "")
    }

    #[test]
    fn numbers_are_written_as_their_format_says() {
        assert_eq!(w("#,##0.00", 1234567.891), "1,234,567.89");
        assert_eq!(w("0.0%", 0.1234), "12.3%");
        assert_eq!(w("$#,##0_);($#,##0)", -1200.), "($1,200)");
        assert_eq!(w("#,##0", -1200.4), "-1,200");
        assert_eq!(w("0", -0.2), "0");
        assert_eq!(w("0000", 42.), "0042");
        assert_eq!(w("0.##", 2.5), "2.5");
        assert_eq!(w("#,##0,\"k\"", 45_600.), "46k");
        assert_eq!(w("0.00E+00", 12345.), "1.23E+04");
        assert_eq!(w("# ?/?", 2.5), "2 1/2");
        assert_eq!(w("000-0000", 5551234.), "555-1234");
        assert_eq!(w("[Red][<0]-0;[Blue]0", -5.), "-5");
        assert_eq!(write("0;[Red]-0", -5.), Written { text: "-5".into(), color: Some("#ff0000"), left: String::new() });
        assert_eq!(w(builtin(44), 0.), "$-");
        assert_eq!(w("[$€-407] #,##0.00", 3.), "€ 3.00");
        assert_eq!(w(";;;", 3.), "");
    }

    #[test]
    fn days_and_hours_are_written_as_their_format_says() {
        assert_eq!(w("yyyy-mm-dd", 45_292.), "2024-01-01");
        assert_eq!(w("dddd, mmmm d, yyyy", 45_351.), "Thursday, February 29, 2024");
        assert_eq!(w("h:mm AM/PM", 0.75), "6:00 PM");
        assert_eq!(w("m/d/yyyy h:mm", 45_292.5), "1/1/2024 12:00");
        assert_eq!(w("[h]:mm:ss", 1.5), "36:00:00");
        assert_eq!(w("mm:ss.0", 0.5 / 86_400.), "00:00.5");
        assert!(is_date("d-mmm-yy") && !is_date("0.00") && !is_date("\"day\" 0"));
    }

    #[test]
    fn a_cell_without_a_format_shows_ten_digits() {
        assert_eq!((general(1. / 3.), general(1200.), general(-0.5), general(1e12)), ("0.333333333".into(), "1200".into(), "-0.5".into(), "1E+12".into()));
        assert_eq!(write_text("\"Mr. \"@", "Pi"), "Mr. Pi");
    }
}
