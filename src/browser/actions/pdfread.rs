//! Per-page PDF text for `read_file` (browser-use uses
//! `pypdf.PdfReader(path).pages[i].extract_text()`): walks the page tree,
//! decodes Flate content streams (object streams included) and maps shown
//! strings through each font's `ToUnicode` CMap (Chrome's `printToPDF`
//! output uses Identity-H fonts that only decode this way), falling back to
//! WinAnsi for simple fonts. Line breaks follow vertical text moves, spaces
//! large `TJ` gaps, as pypdf does in its default mode.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
enum P {
    Null,
    Bool(bool),
    Num(f64),
    Name(String),
    Str(Vec<u8>),
    Arr(Vec<P>),
    Dict(Vec<(String, P)>),
    Ref(u32),
    Op(String),
}

impl P {
    fn get(&self, k: &str) -> Option<&P> {
        match self {
            P::Dict(d) => d.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    fn num(&self) -> Option<f64> {
        match self {
            P::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn name(&self) -> Option<&str> {
        match self {
            P::Name(n) => Some(n),
            _ => None,
        }
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b'\x0c' | b'\0')
}
fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Lexer<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() {
            if is_ws(self.b[self.i]) {
                self.i += 1;
            } else if self.b[self.i] == b'%' {
                while self.i < self.b.len() && !matches!(self.b[self.i], b'\n' | b'\r') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
    }

    fn regular(&mut self) -> &'a [u8] {
        let s = self.i;
        while self.i < self.b.len() && !is_ws(self.b[self.i]) && !is_delim(self.b[self.i]) {
            self.i += 1;
        }
        &self.b[s..self.i]
    }

    fn literal(&mut self) -> Vec<u8> {
        // At '('.
        self.i += 1;
        let mut depth = 1;
        let mut out = Vec::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            match c {
                b'\\' => {
                    let Some(&e) = self.b.get(self.i) else { break };
                    self.i += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.b.get(self.i) == Some(&b'\n') {
                                self.i += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.b.get(self.i) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.i += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    depth += 1;
                    out.push(c);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out
    }

    fn hex(&mut self) -> Vec<u8> {
        // At '<' (not '<<').
        self.i += 1;
        let mut digits = Vec::new();
        while self.i < self.b.len() && self.b[self.i] != b'>' {
            if let Some(d) = (self.b[self.i] as char).to_digit(16) {
                digits.push(d as u8);
            }
            self.i += 1;
        }
        self.i += 1;
        if digits.len() % 2 == 1 {
            digits.push(0);
        }
        digits.chunks(2).map(|p| p[0] * 16 + p[1]).collect()
    }

    fn next(&mut self) -> Option<P> {
        self.skip_ws();
        let c = *self.b.get(self.i)?;
        match c {
            b'(' => Some(P::Str(self.literal())),
            b'<' if self.b.get(self.i + 1) == Some(&b'<') => {
                self.i += 2;
                let mut d = Vec::new();
                loop {
                    self.skip_ws();
                    if self.b.get(self.i..self.i + 2) == Some(b">>") {
                        self.i += 2;
                        break;
                    }
                    match self.next()? {
                        P::Name(k) => {
                            let v = self.next().unwrap_or(P::Null);
                            d.push((k, v));
                        }
                        _ => {}
                    }
                }
                Some(P::Dict(d))
            }
            b'<' => Some(P::Str(self.hex())),
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                loop {
                    self.skip_ws();
                    match self.b.get(self.i) {
                        None => break,
                        Some(b']') => {
                            self.i += 1;
                            break;
                        }
                        _ => a.push(self.next()?),
                    }
                }
                Some(P::Arr(a))
            }
            b'/' => {
                self.i += 1;
                let raw = self.regular();
                let mut name = Vec::new();
                let mut k = 0;
                while k < raw.len() {
                    if raw[k] == b'#' && k + 2 < raw.len() {
                        if let Ok(v) = u8::from_str_radix(&String::from_utf8_lossy(&raw[k + 1..k + 3]), 16) {
                            name.push(v);
                            k += 3;
                            continue;
                        }
                    }
                    name.push(raw[k]);
                    k += 1;
                }
                Some(P::Name(String::from_utf8_lossy(&name).into_owned()))
            }
            b')' | b'>' | b']' | b'{' | b'}' => {
                self.i += 1;
                Some(P::Op(String::from_utf8_lossy(&[c]).into_owned()))
            }
            _ => {
                let tok = self.regular();
                if tok.is_empty() {
                    self.i += 1;
                    return Some(P::Null);
                }
                let s = String::from_utf8_lossy(tok).into_owned();
                if let Ok(n) = s.parse::<f64>() {
                    // `n g R`
                    let save = self.i;
                    if n.fract() == 0.0 && n >= 0.0 {
                        self.skip_ws();
                        let g = self.regular();
                        if !g.is_empty() && g.iter().all(u8::is_ascii_digit) {
                            self.skip_ws();
                            if self.b.get(self.i) == Some(&b'R')
                                && self.b.get(self.i + 1).map_or(true, |&b| is_ws(b) || is_delim(b))
                            {
                                self.i += 1;
                                return Some(P::Ref(n as u32));
                            }
                        }
                    }
                    self.i = save;
                    return Some(P::Num(n));
                }
                Some(match s.as_str() {
                    "true" => P::Bool(true),
                    "false" => P::Bool(false),
                    "null" => P::Null,
                    _ => P::Op(s),
                })
            }
        }
    }
}

struct Obj {
    value: P,
    stream: Option<Vec<u8>>,
}

fn find(h: &[u8], n: &[u8], from: usize) -> Option<usize> {
    if from >= h.len() || n.is_empty() {
        return None;
    }
    h[from..].windows(n.len()).position(|w| w == n).map(|p| p + from)
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    miniz_oxide::inflate::decompress_to_vec_zlib(data)
        .ok()
        .or_else(|| miniz_oxide::inflate::decompress_to_vec(data).ok())
}

fn decode_stream(dict: &P, raw: &[u8]) -> Vec<u8> {
    let flate = match dict.get("Filter") {
        Some(P::Name(n)) => n == "FlateDecode",
        Some(P::Arr(a)) => a.iter().any(|f| f.name() == Some("FlateDecode")),
        _ => false,
    };
    if flate {
        inflate(raw).unwrap_or_default()
    } else {
        raw.to_vec()
    }
}

fn parse_objects(b: &[u8]) -> HashMap<u32, Obj> {
    static OBJ: std::sync::OnceLock<regex::bytes::Regex> = std::sync::OnceLock::new();
    let obj_re = OBJ.get_or_init(|| regex::bytes::Regex::new(r"(\d+)\s+\d+\s+obj\b").unwrap());
    let mut objs = HashMap::new();
    let mut pos = 0;
    while let Some(m) = obj_re.captures_at(b, pos) {
        let whole = m.get(0).unwrap();
        pos = whole.end();
        let Some(num) = std::str::from_utf8(&m[1]).ok().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let at = whole.end() - 4;
        let mut lx = Lexer { b, i: at + 4 };
        let Some(value) = lx.next() else { continue };
        lx.skip_ws();
        let mut stream = None;
        if b.get(lx.i..lx.i + 6) == Some(b"stream") {
            let mut ds = lx.i + 6;
            if b.get(ds) == Some(&b'\r') {
                ds += 1;
            }
            if b.get(ds) == Some(&b'\n') {
                ds += 1;
            }
            let len = value.get("Length").and_then(P::num).map(|n| n as usize);
            let end = match len {
                Some(l) if ds + l <= b.len() && find(b, b"endstream", ds + l).is_some_and(|e| e - (ds + l) < 4) => ds + l,
                _ => find(b, b"endstream", ds).unwrap_or(b.len()),
            };
            let mut raw = &b[ds..end.min(b.len())];
            while raw.last().is_some_and(|c| matches!(c, b'\r' | b'\n')) && len.is_none() {
                raw = &raw[..raw.len() - 1];
            }
            stream = Some(decode_stream(&value, raw));
            pos = end;
        }
        objs.insert(num, Obj { value, stream });
    }
    // Objects inside object streams.
    let mut extra = Vec::new();
    for o in objs.values() {
        if o.value.get("Type").and_then(P::name) != Some("ObjStm") {
            continue;
        }
        let (Some(data), Some(n), Some(first)) = (
            o.stream.as_ref(),
            o.value.get("N").and_then(P::num),
            o.value.get("First").and_then(P::num),
        ) else {
            continue;
        };
        let mut hdr = Lexer { b: &data[..(first as usize).min(data.len())], i: 0 };
        let mut pairs = Vec::new();
        for _ in 0..n as usize {
            let (Some(P::Num(num)), Some(P::Num(off))) = (hdr.next(), hdr.next()) else { break };
            pairs.push((num as u32, off as usize));
        }
        for (num, off) in pairs {
            let mut lx = Lexer { b: data, i: first as usize + off };
            if let Some(v) = lx.next() {
                extra.push((num, v));
            }
        }
    }
    for (num, value) in extra {
        objs.entry(num).or_insert(Obj { value, stream: None });
    }
    objs
}

fn deref<'a>(objs: &'a HashMap<u32, Obj>, p: &'a P) -> Option<&'a P> {
    match p {
        P::Ref(n) => objs.get(n).map(|o| &o.value),
        other => Some(other),
    }
}

/// A font's code -> text mapping.
struct FontMap {
    two_byte: bool,
    map: HashMap<u32, String>,
}

fn utf16be(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
    String::from_utf16_lossy(&units)
}

fn be_num(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |a, &x| (a << 8) | x as u32)
}

fn parse_cmap(data: &[u8]) -> (HashMap<u32, String>, Option<usize>) {
    let mut lx = Lexer { b: data, i: 0 };
    let mut toks = Vec::new();
    while let Some(t) = lx.next() {
        toks.push(t);
        if lx.i >= data.len() {
            break;
        }
    }
    let mut map = HashMap::new();
    let mut code_len = None;
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            P::Op(op) if op == "begincodespacerange" => {
                if let Some(P::Str(lo)) = toks.get(i + 1) {
                    code_len = Some(lo.len());
                }
            }
            P::Op(op) if op == "beginbfchar" => {
                let mut j = i + 1;
                while let (Some(P::Str(src)), Some(P::Str(dst))) = (toks.get(j), toks.get(j + 1)) {
                    map.insert(be_num(src), utf16be(dst));
                    j += 2;
                }
                i = j;
                continue;
            }
            P::Op(op) if op == "beginbfrange" => {
                let mut j = i + 1;
                while let (Some(P::Str(lo)), Some(P::Str(hi))) = (toks.get(j), toks.get(j + 1)) {
                    let (lo, hi) = (be_num(lo), be_num(hi));
                    match toks.get(j + 2) {
                        Some(P::Str(dst)) => {
                            let base: Vec<u16> =
                                dst.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
                            for (k, code) in (lo..=hi.min(lo + 0xffff)).enumerate() {
                                let mut u = base.clone();
                                if let Some(last) = u.last_mut() {
                                    *last = last.wrapping_add(k as u16);
                                }
                                map.insert(code, String::from_utf16_lossy(&u));
                            }
                        }
                        Some(P::Arr(a)) => {
                            for (k, d) in a.iter().enumerate() {
                                if let P::Str(d) = d {
                                    map.insert(lo + k as u32, utf16be(d));
                                }
                            }
                        }
                        _ => {}
                    }
                    j += 3;
                }
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    (map, code_len)
}

fn win_ansi_char(b: u8) -> char {
    match b {
        0x80 => '\u{20ac}',
        0x85 => '\u{2026}',
        0x91 => '\u{2018}',
        0x92 => '\u{2019}',
        0x93 => '\u{201c}',
        0x94 => '\u{201d}',
        0x95 => '\u{2022}',
        0x96 => '\u{2013}',
        0x97 => '\u{2014}',
        0x99 => '\u{2122}',
        b => b as char,
    }
}

fn font_map(objs: &HashMap<u32, Obj>, font: &P) -> FontMap {
    let two_byte = font.get("Subtype").and_then(P::name) == Some("Type0");
    let mut fm = FontMap { two_byte, map: HashMap::new() };
    if let Some(P::Ref(n)) = font.get("ToUnicode") {
        if let Some(data) = objs.get(n).and_then(|o| o.stream.as_ref()) {
            let (map, len) = parse_cmap(data);
            fm.map = map;
            if let Some(l) = len {
                fm.two_byte = l == 2;
            }
        }
    }
    fm
}

fn decode_with(fm: Option<&FontMap>, s: &[u8]) -> String {
    match fm {
        Some(fm) if fm.two_byte => s
            .chunks(2)
            .map(|c| {
                let code = be_num(c);
                fm.map
                    .get(&code)
                    .cloned()
                    .unwrap_or_else(|| char::from_u32(code).map(String::from).unwrap_or_default())
            })
            .collect(),
        Some(fm) if !fm.map.is_empty() => s
            .iter()
            .map(|&b| fm.map.get(&(b as u32)).cloned().unwrap_or_else(|| win_ansi_char(b).to_string()))
            .collect(),
        _ => s.iter().map(|&b| win_ansi_char(b)).collect(),
    }
}

/// The text of one content stream.
fn content_text(data: &[u8], fonts: &HashMap<String, FontMap>) -> String {
    let mut lx = Lexer { b: data, i: 0 };
    let mut operands: Vec<P> = Vec::new();
    let mut out = String::new();
    let mut font: Option<&FontMap> = None;
    let mut size = 1.0f64;
    let (mut ty, mut ly) = (0.0f64, 0.0f64);
    let mut last_y: Option<f64> = None;
    let mut leading = 0.0;
    let emit = |out: &mut String, text: &str, y: f64, last_y: &mut Option<f64>| {
        if let Some(prev) = *last_y {
            if (prev - y).abs() > 1.0 {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        out.push_str(text);
        *last_y = Some(y);
    };
    while lx.i < data.len() {
        let Some(t) = lx.next() else { break };
        let P::Op(op) = t else {
            operands.push(t);
            continue;
        };
        let n = |k: usize| operands.get(k).and_then(P::num).unwrap_or(0.0);
        match op.as_str() {
            "BI" => {
                // Inline image: skip to EI.
                if let Some(e) = find(data, b"EI", lx.i) {
                    lx.i = e + 2;
                }
            }
            "BT" => {
                ty = 0.0;
                ly = 0.0;
            }
            "Tf" => {
                if let Some(P::Name(f)) = operands.first() {
                    font = fonts.get(f);
                }
                size = n(1);
            }
            "TL" => leading = n(0),
            "Td" => {
                ly += n(1);
                ty = ly;
            }
            "TD" => {
                leading = -n(1);
                ly += n(1);
                ty = ly;
            }
            "Tm" => {
                ly = n(5);
                ty = ly;
            }
            "T*" => {
                ly -= leading;
                ty = ly;
            }
            "Tj" => {
                if let Some(P::Str(s)) = operands.first() {
                    let txt = decode_with(font, s);
                    emit(&mut out, &txt, ty, &mut last_y);
                }
            }
            "'" | "\"" => {
                ly -= leading;
                ty = ly;
                if let Some(P::Str(s)) = operands.last() {
                    let txt = decode_with(font, s);
                    emit(&mut out, &txt, ty, &mut last_y);
                }
            }
            "TJ" => {
                if let Some(P::Arr(a)) = operands.first() {
                    let mut txt = String::new();
                    for item in a {
                        match item {
                            P::Str(s) => txt.push_str(&decode_with(font, s)),
                            P::Num(k) if *k < -200.0 && !txt.ends_with(' ') && !txt.is_empty() => txt.push(' '),
                            _ => {}
                        }
                    }
                    emit(&mut out, &txt, ty, &mut last_y);
                }
            }
            _ => {}
        }
        let _ = size;
        operands.clear();
    }
    out
}

fn collect_pages(objs: &HashMap<u32, Obj>, node: &P, inherited: Option<&P>, out: &mut Vec<(P, Option<P>)>, depth: usize) {
    if depth > 64 {
        return;
    }
    let res = node.get("Resources").or(inherited);
    match node.get("Type").and_then(P::name) {
        Some("Pages") => {
            if let Some(P::Arr(kids)) = node.get("Kids").and_then(|k| deref(objs, k)) {
                for k in kids {
                    if let Some(kid) = deref(objs, k) {
                        collect_pages(objs, kid, res, out, depth + 1);
                    }
                }
            }
        }
        _ => out.push((node.clone(), res.cloned())),
    }
}

/// Text of every page, in page order.
pub fn page_texts(bytes: &[u8]) -> Result<Vec<String>, String> {
    if !bytes.starts_with(b"%PDF-") && find(bytes, b"%PDF-", 0).map_or(true, |p| p > 1024) {
        return Err("EOF marker not found".into());
    }
    let objs = parse_objects(bytes);
    let root = objs
        .values()
        .find(|o| o.value.get("Type").and_then(P::name) == Some("Catalog"))
        .map(|o| &o.value)
        .ok_or("Cannot find Root object in pdf")?;
    let pages_root = root.get("Pages").and_then(|p| deref(&objs, p)).ok_or("Cannot find /Pages")?;
    let mut pages = Vec::new();
    collect_pages(&objs, pages_root, None, &mut pages, 0);
    let mut texts = Vec::new();
    for (page, res) in pages {
        let mut fonts = HashMap::new();
        if let Some(res) = res.as_ref().and_then(|r| deref(&objs, r)) {
            if let Some(P::Dict(fd)) = res.get("Font").and_then(|f| deref(&objs, f)) {
                for (name, f) in fd {
                    if let Some(font) = deref(&objs, f) {
                        fonts.insert(name.clone(), font_map(&objs, font));
                    }
                }
            }
        }
        let refs: Vec<u32> = match page.get("Contents") {
            Some(P::Ref(n)) => match objs.get(n).map(|o| &o.value) {
                Some(P::Arr(a)) => a.iter().filter_map(|r| if let P::Ref(n) = r { Some(*n) } else { None }).collect(),
                _ => vec![*n],
            },
            Some(P::Arr(a)) => a.iter().filter_map(|r| if let P::Ref(n) = r { Some(*n) } else { None }).collect(),
            _ => vec![],
        };
        let mut data = Vec::new();
        for r in refs {
            if let Some(s) = objs.get(&r).and_then(|o| o.stream.as_ref()) {
                data.extend_from_slice(s);
                data.push(b'\n');
            }
        }
        texts.push(content_text(&data, &fonts));
    }
    Ok(texts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_generated_pdf_pages() {
        let pdf = super::super::pdfgen::markdown_pdf("# Title\n\nHello (world) \\ ok\n- item");
        let pages = page_texts(&pdf).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0], "Title\nHello (world) \\ ok\n\u{2022} item");
    }

    #[test]
    fn tounicode_identity_h() {
        let cmap = b"begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange 2 beginbfchar <0001> <0048> <0002> <0069> endbfchar 1 beginbfrange <0003> <0004> <0041> endbfrange endcmap";
        let (map, len) = parse_cmap(cmap);
        assert_eq!(len, Some(2));
        let fm = FontMap { two_byte: true, map };
        assert_eq!(decode_with(Some(&fm), &[0, 1, 0, 2, 0, 3, 0, 4]), "HiAB");
    }
}
