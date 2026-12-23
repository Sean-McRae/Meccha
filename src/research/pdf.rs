//! Light PDF text extraction: inflate content streams (FlateDecode, via the
//! pure-Rust `miniz_oxide` already in the dependency tree) and read the text
//! operators (`Tj`, `TJ`, `'`, `"`). Handles the common case of PDFs written
//! by LaTeX, word processors and browsers with simple or Identity-H fonts
//! whose strings are ASCII or UTF-16. Fonts with custom encodings (ToUnicode
//! maps) and scanned pages are not decoded: `extract_text` then returns
//! `None` and the caller says so.

const MAX_STREAM: usize = 32 * 1024 * 1024;

/// Whether bytes are a PDF.
pub fn is_pdf(content_type: &str, bytes: &[u8]) -> bool {
    content_type.contains("application/pdf") || bytes.starts_with(b"%PDF-")
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

fn rfind(hay: &[u8], needle: &[u8], before: usize) -> Option<usize> {
    let end = before.min(hay.len());
    hay[..end].windows(needle.len()).rposition(|w| w == needle)
}

/// Decoded content of every stream in the file that isn't an image or font.
fn streams(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(start) = find(bytes, b"stream", pos) {
        // Skip the "stream" inside "endstream".
        if start >= 3 && &bytes[start - 3..start] == b"end" {
            pos = start + 6;
            continue;
        }
        let mut data_start = start + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end) = find(bytes, b"endstream", data_start) else { break };
        // The stream's dictionary: from its "N 0 obj" (nested dicts and all).
        let dict_start = rfind(bytes, b"obj", start).or_else(|| rfind(bytes, b"<<", start)).unwrap_or(0);
        let dict = String::from_utf8_lossy(&bytes[dict_start..start]).to_string();
        pos = end + 9;
        if dict.contains("/Image") || dict.contains("/FontFile") || dict.contains("/XRef") || dict.contains("/Metadata") {
            continue;
        }
        let raw = &bytes[data_start..end];
        let decoded = if dict.contains("/FlateDecode") {
            miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, MAX_STREAM)
                .or_else(|_| miniz_oxide::inflate::decompress_to_vec_with_limit(raw, MAX_STREAM))
                .ok()
        } else if dict.contains("/Filter") {
            None // DCT, LZW, ASCII85…: not text we can read
        } else {
            Some(raw.to_vec())
        };
        if let Some(d) = decoded {
            out.push(d);
        }
    }
    out
}

/// Bytes of a string operand → text. UTF-16 (BOM or two-byte CIDs with a
/// zero high byte) is decoded as such; otherwise Latin-1.
fn decode_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes.chunks(2).all(|c| c[0] == 0) {
        return bytes.chunks(2).map(|c| c[1] as char).collect();
    }
    bytes.iter().map(|&b| b as char).collect()
}

fn parse_literal(data: &[u8], mut i: usize) -> (Vec<u8>, usize) {
    // `i` is just past '('.
    let mut out = Vec::new();
    let mut depth = 1;
    while i < data.len() {
        let b = data[i];
        match b {
            b'\\' if i + 1 < data.len() => {
                i += 1;
                let e = data[i];
                match e {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'b' | b'f' => {}
                    b'0'..=b'7' => {
                        let mut v = 0u32;
                        let mut n = 0;
                        while n < 3 && i < data.len() && (b'0'..=b'7').contains(&data[i]) {
                            v = v * 8 + (data[i] - b'0') as u32;
                            i += 1;
                            n += 1;
                        }
                        out.push(v as u8);
                        continue;
                    }
                    b'\r' | b'\n' => {}
                    other => out.push(other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b);
            }
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return (out, i + 1);
                }
                out.push(b);
            }
            _ => out.push(b),
        }
        i += 1;
    }
    (out, i)
}

fn parse_hex(data: &[u8], mut i: usize) -> (Vec<u8>, usize) {
    let mut digits = Vec::new();
    while i < data.len() && data[i] != b'>' {
        if data[i].is_ascii_hexdigit() {
            digits.push(data[i]);
        }
        i += 1;
    }
    if digits.len() % 2 == 1 {
        digits.push(b'0');
    }
    let bytes = digits
        .chunks(2)
        .filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap_or("00"), 16).ok())
        .collect();
    (bytes, i + 1)
}

/// Text shown by one content stream.
fn stream_text(data: &[u8]) -> String {
    let mut out = String::new();
    let mut operands: Vec<String> = Vec::new(); // strings since the last operator
    let mut numbers: Vec<f64> = Vec::new();
    let mut in_text = false;
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        match b {
            b'(' => {
                let (s, next) = parse_literal(data, i + 1);
                operands.push(decode_string(&s));
                i = next;
            }
            b'<' if data.get(i + 1) == Some(&b'<') => i += 2,
            b'>' if data.get(i + 1) == Some(&b'>') => i += 2,
            b'<' => {
                let (s, next) = parse_hex(data, i + 1);
                operands.push(decode_string(&s));
                i = next;
            }
            b'[' | b']' => i += 1,
            b'%' => {
                while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                    i += 1;
                }
            }
            b'-' | b'+' | b'.' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < data.len() && (data[i].is_ascii_digit() || data[i] == b'.') {
                    i += 1;
                }
                let n: f64 = std::str::from_utf8(&data[start..i]).ok().and_then(|s| s.parse().ok()).unwrap_or(0.0);
                numbers.push(n);
                // A large negative kern inside TJ is a word gap.
                if n < -180.0 && !operands.is_empty() {
                    operands.push(" ".into());
                }
            }
            c if c.is_ascii_alphabetic() || c == b'\'' || c == b'"' || c == b'*' => {
                let start = i;
                i += 1;
                while i < data.len() && (data[i].is_ascii_alphabetic() || data[i] == b'*') {
                    i += 1;
                }
                let op = std::str::from_utf8(&data[start..i]).unwrap_or("");
                match op {
                    "BT" => in_text = true,
                    "ET" => {
                        in_text = false;
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    "Tj" | "TJ" if in_text => out.push_str(&operands.concat()),
                    "'" | "\"" if in_text => {
                        out.push('\n');
                        out.push_str(&operands.concat());
                    }
                    "T*" if in_text => out.push('\n'),
                    "Td" | "TD" if in_text => {
                        let ty = numbers.get(numbers.len().wrapping_sub(1)).copied().unwrap_or(0.0);
                        let tx = numbers.get(numbers.len().wrapping_sub(2)).copied().unwrap_or(0.0);
                        if ty.abs() > 0.01 {
                            out.push('\n');
                        } else if tx > 0.0 && !out.ends_with(' ') {
                            out.push(' ');
                        }
                    }
                    "Tm" if in_text => {
                        if !out.ends_with('\n') && !out.ends_with(' ') {
                            out.push(' ');
                        }
                    }
                    _ => {}
                }
                operands.clear();
                numbers.clear();
            }
            _ => i += 1,
        }
    }
    out
}

/// The text of a PDF, or `None` when nothing readable could be decoded.
pub fn extract_text(bytes: &[u8]) -> Option<String> {
    if !bytes.starts_with(b"%PDF-") {
        return None;
    }
    let mut text = String::new();
    for data in streams(bytes) {
        if find(&data, b"BT", 0).is_none() {
            continue;
        }
        let t = stream_text(&data);
        if !t.trim().is_empty() {
            text.push_str(&t);
            text.push('\n');
        }
    }
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        lines.push(line);
    }
    let joined = lines.join("\n");
    let total = joined.chars().filter(|c| !c.is_whitespace()).count();
    let readable = joined.chars().filter(|c| c.is_alphanumeric() || c.is_ascii_punctuation()).count();
    // Undecoded custom font encodings come out as control-char soup.
    if total < 40 || (readable as f64) < 0.8 * total as f64 {
        return None;
    }
    Some(joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdf_with(content: &[u8], compress: bool) -> Vec<u8> {
        let (dict, body) = if compress {
            ("<< /Length 0 /Filter /FlateDecode >>", miniz_oxide::deflate::compress_to_vec_zlib(content, 6))
        } else {
            ("<< /Length 0 >>", content.to_vec())
        };
        let mut out = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\n4 0 obj\n".to_vec();
        out.extend_from_slice(dict.as_bytes());
        out.extend_from_slice(b"\nstream\n");
        out.extend_from_slice(&body);
        out.extend_from_slice(b"\nendstream\nendobj\n5 0 obj\n<< /Subtype /Image /Length 3 >>\nstream\n\x00\x01\x02\nendstream\nendobj\ntrailer\n%%EOF\n");
        out
    }

    const CONTENT: &[u8] = b"BT /F1 12 Tf 72 720 Td (Attention Is All You Need) Tj 0 -14 Td [(The domi) 20 (nant sequence) -250 (transduction models)] TJ T* (are based on \\(complex\\) recurrent networks.) Tj ET\nBT <0054006800650020004500530054> Tj ET";

    #[test]
    fn extracts_text_from_flate_and_plain_streams() {
        for compress in [true, false] {
            let text = extract_text(&pdf_with(CONTENT, compress)).expect("text");
            assert!(text.starts_with("Attention Is All You Need\nThe dominant sequence transduction models\nare based on (complex) recurrent networks."), "{text}");
            assert!(text.contains("The EST"), "UTF-16 CIDs decode: {text}");
        }
    }

    #[test]
    fn unreadable_pdfs_say_none() {
        assert_eq!(extract_text(b"not a pdf"), None);
        assert_eq!(extract_text(&pdf_with(b"BT (x) Tj ET", true)), None, "too little text");
        let soup: Vec<u8> = b"BT <0102030405060708090a0b0c0d0e0f10111213141516171819> Tj <0102030405060708090a0b0c0d0e0f10111213141516171819> Tj ET".to_vec();
        assert_eq!(extract_text(&pdf_with(&soup, true)), None, "custom encodings are not passed off as text");
        assert!(is_pdf("", b"%PDF-1.7") && is_pdf("application/pdf", b""));
    }
}
