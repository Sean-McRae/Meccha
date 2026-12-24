//! browser-use's `FileSystem` (filesystem/file_system.py): in-memory files
//! of 14 types mirrored to `FS_DIR/browseruse_agent_data`, the filename
//! rules and every message the file actions return.
//!
//! Formats: text types are written as UTF-8; `.csv` is normalized through
//! Python-`csv`-compatible parsing; `.pdf` is rendered from the markdown
//! subset browser-use's reportlab renderer understands ([`super::pdfgen`]);
//! `.docx` is a WordprocessingML package with the same paragraphs and
//! heading styles python-docx writes; images are base64 checked against
//! their magic bytes and written decoded. Reading external `.pdf`/`.docx`
//! files goes through [`super::pdfread`] and an in-memory unzip.

use super::common::thousands;
use super::registry::py_strip;
use crate::browser::traits::ActionCtx;
use base64::Engine;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// browser-use: filesystem.file_system.UNSUPPORTED_BINARY_EXTENSIONS
pub const UNSUPPORTED_BINARY_EXTENSIONS: &[&str] = &[
    "bmp", "svg", "ico", "mp3", "mp4", "wav", "avi", "mov", "zip", "tar", "gz", "rar", "exe", "bin",
    "dll", "so",
];

/// `FileSystem._file_types` keys, in order.
pub const FILE_TYPES: &[&str] = &[
    "md", "txt", "json", "jsonl", "csv", "pdf", "docx", "html", "xml", "png", "gif", "jpg", "jpeg",
    "webp",
];

/// browser-use: DEFAULT_FILE_SYSTEM_PATH
pub const DEFAULT_FILE_SYSTEM_PATH: &str = "browseruse_agent_data";

const BINARY_TYPES: &[&str] = &["png", "gif", "jpg", "jpeg", "webp"];

/// `os.path.basename` (POSIX).
pub fn basename(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[i + 1..],
        None => p,
    }
}

/// browser-use: _build_filename_error_message
pub fn build_filename_error_message(file_name: &str, supported: &[&str]) -> String {
    let base = basename(file_name);
    let exts = supported.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
    if let Some((_, ext)) = base.rsplit_once('.') {
        let ext_lower = ext.to_lowercase();
        if UNSUPPORTED_BINARY_EXTENSIONS.contains(&ext_lower.as_str()) {
            return format!(
                "Error: Cannot write binary/image file '{base}'. The write_file tool only supports text-based files. Supported extensions: {exts}. For screenshots, the browser automatically captures them - do not try to save screenshots as files."
            );
        }
        if !supported.contains(&ext_lower.as_str()) {
            return format!(
                "Error: Unsupported file extension '.{ext_lower}' in '{base}'. Supported extensions: {exts}. Please rename the file to use a supported extension."
            );
        }
    }
    if !base.contains('.') {
        return format!(
            "Error: Filename '{base}' has no extension. Please add a supported extension: {exts}."
        );
    }
    format!(
        "Error: Invalid filename '{base}'. Filenames must contain only letters, numbers, underscores, hyphens, dots, parentheses, and spaces. Supported extensions: {exts}."
    )
}

/// browser-use: _split_heading
pub fn split_heading(line: &str) -> (&str, Option<u8>) {
    if let Some(t) = line.strip_prefix("### ") {
        return (t, Some(3));
    }
    if let Some(t) = line.strip_prefix("## ") {
        return (t, Some(2));
    }
    if let Some(t) = line.strip_prefix("# ") {
        return (t, Some(1));
    }
    (line, None)
}

/// Python `str.splitlines()`.
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if brk {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    end = j + 1;
                }
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

// ---------------------------------------------------------------------------
// Files

/// What a file operation raised: `FileSystemError` (its text is returned
/// as is) or any other exception (the FileSystem method prefixes it).
#[derive(Debug, Clone, PartialEq)]
pub enum FileError {
    /// browser-use: FileSystemError
    Fs(String),
    Other(String),
}

impl FileError {
    /// The FileSystem method's `except` ladder; `prefix` is e.g.
    /// `Error: Could not write to file 'x.md'.`
    fn message(self, prefix: &str) -> String {
        match self {
            FileError::Fs(m) => m,
            FileError::Other(m) => format!("{prefix} {m}"),
        }
    }
}

/// One in-memory file (`BaseFile` and subclasses).
#[derive(Debug, Clone, PartialEq)]
pub struct FsFile {
    pub name: String,
    pub extension: String,
    pub content: String,
}

impl FsFile {
    pub fn new(name: &str, extension: &str) -> FsFile {
        FsFile {
            name: name.to_string(),
            extension: extension.to_string(),
            content: String::new(),
        }
    }

    /// browser-use: BaseFile.full_name
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.name, self.extension)
    }

    fn is_binary(&self) -> bool {
        BINARY_TYPES.contains(&self.extension.as_str())
    }

    fn decoded(&self) -> Result<Vec<u8>, String> {
        b64_validate(&self.content)
    }

    /// browser-use: BaseFile.write_file_content (+ CsvFile / Base64BinaryFile)
    pub fn write_file_content(&mut self, content: &str) -> Result<(), FileError> {
        if self.extension == "csv" {
            self.content = normalize_csv(content).map_err(FileError::Other)?;
            return Ok(());
        }
        if self.is_binary() {
            self.validate_binary(content)?;
        }
        self.content = content.to_string();
        Ok(())
    }

    /// browser-use: BaseFile.append_file_content (+ CsvFile / Base64BinaryFile)
    pub fn append_file_content(&mut self, content: &str) -> Result<(), FileError> {
        if self.is_binary() {
            return Err(FileError::Fs(format!(
                "Error: cannot append to binary file '{}'. Overwrite it instead.",
                self.full_name()
            )));
        }
        if self.extension == "csv" {
            let new = normalize_csv(content).map_err(FileError::Other)?;
            if new.trim_matches(['\n', '\r']).is_empty() {
                return Ok(());
            }
            let mut existing = self.content.clone();
            if !existing.is_empty() && !existing.ends_with('\n') {
                existing.push('\n');
            }
            self.content = normalize_csv(&(existing + &new)).map_err(FileError::Other)?;
            return Ok(());
        }
        self.content.push_str(content);
        Ok(())
    }

    fn validate_binary(&self, content: &str) -> Result<(), FileError> {
        let data = b64_validate(content).map_err(|e| {
            FileError::Fs(format!(
                "Error: content for '{}' is not valid base64. For images, provide the base64 of a valid {} file. ({e})",
                self.full_name(),
                self.extension
            ))
        })?;
        let magic: &[&[u8]] = match self.extension.as_str() {
            "png" => &[b"\x89PNG\r\n\x1a\n"],
            "gif" => &[b"GIF87a", b"GIF89a"],
            "jpg" | "jpeg" => &[b"\xff\xd8\xff"],
            "webp" => &[b"RIFF"],
            _ => &[],
        };
        if !magic.is_empty() && !magic.iter().any(|m| data.starts_with(m)) {
            return Err(FileError::Fs(format!(
                "Error: content for '{}' is valid base64 but not a {} image (wrong magic bytes). Provide the base64 of a real {} file.",
                self.full_name(),
                self.extension,
                self.extension
            )));
        }
        if self.extension == "webp" && !(data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP") {
            return Err(FileError::Fs(format!(
                "Error: content for '{}' is not a valid WEBP file.",
                self.full_name()
            )));
        }
        Ok(())
    }

    /// browser-use: BaseFile.read (+ Base64BinaryFile.read)
    pub fn read(&self) -> String {
        if self.is_binary() {
            return match self.decoded() {
                Ok(d) => format!("[binary {} file, {} bytes]", self.extension, d.len()),
                Err(_) => "[binary file: content is not valid base64]".into(),
            };
        }
        self.content.clone()
    }

    /// browser-use: BaseFile.sync_to_disk (per type)
    pub fn sync_to_disk(&self, dir: &Path) -> Result<(), FileError> {
        let path = dir.join(self.full_name());
        let fail = |e: String| FileError::Fs(format!("Error: Could not write to file '{}'. {e}", self.full_name()));
        match self.extension.as_str() {
            "pdf" => {
                let bytes = super::pdfgen::markdown_pdf(&self.content);
                std::fs::write(&path, bytes).map_err(|e| fail(py_os_error(&e, &path)))
            }
            "docx" => {
                let bytes = docx_bytes(&self.content).map_err(fail)?;
                std::fs::write(&path, bytes).map_err(|e| fail(py_os_error(&e, &path)))
            }
            e if BINARY_TYPES.contains(&e) => {
                let data = self.decoded().unwrap_or_default();
                std::fs::write(&path, data).map_err(|e| FileError::Other(py_os_error(&e, &path)))
            }
            _ => std::fs::write(&path, self.content.as_bytes())
                .map_err(|e| FileError::Other(py_os_error(&e, &path))),
        }
    }
}

/// `str(OSError)` as Python prints it: `[Errno 2] No such file or directory: '/x'`.
pub fn py_os_error(e: &std::io::Error, path: &Path) -> String {
    let code = e.raw_os_error().unwrap_or(0);
    let mut msg = e.to_string();
    if let Some(i) = msg.find(" (os error") {
        msg.truncate(i);
    }
    format!(
        "[Errno {code}] {msg}: {}",
        crate::browser::pyfmt::py_repr_str(&path.display().to_string())
    )
}

/// `base64.b64decode(''.join(s.split()), validate=True)`.
fn b64_validate(s: &str) -> Result<Vec<u8>, String> {
    let joined: String = s.split_whitespace().collect();
    if !joined
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
    {
        return Err("Only base64 data is allowed".into());
    }
    if !joined.len().is_multiple_of(4) {
        return Err("Incorrect padding".into());
    }
    base64::engine::general_purpose::STANDARD
        .decode(joined.as_bytes())
        .map_err(|_| "Non-base64 digit found".to_string())
}

// ---------------------------------------------------------------------------
// CSV (Python `csv` module, excel dialect)

/// `csv.reader` over `io.StringIO(text)`.
pub fn csv_read(text: &str) -> Result<Vec<Vec<String>>, String> {
    #[derive(PartialEq, Clone, Copy)]
    enum S {
        StartRecord,
        StartField,
        InField,
        InQuoted,
        QuoteInQuoted,
        EatCrnl,
    }
    let mut rows = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut state = S::StartRecord;
    // StringIO iterates lines ending in '\n'.
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.is_empty() {
        lines.push("");
    }
    for line in lines {
        for c in line.chars() {
            match state {
                S::StartRecord | S::StartField => {
                    if state == S::StartRecord && (c == '\n' || c == '\r') {
                        state = S::EatCrnl;
                        continue;
                    }
                    if c == '\n' || c == '\r' {
                        fields.push(std::mem::take(&mut field));
                        state = S::EatCrnl;
                    } else if c == '"' {
                        state = S::InQuoted;
                    } else if c == ',' {
                        fields.push(std::mem::take(&mut field));
                        state = S::StartField;
                    } else {
                        field.push(c);
                        state = S::InField;
                    }
                }
                S::InField => {
                    if c == '\n' || c == '\r' {
                        fields.push(std::mem::take(&mut field));
                        state = S::EatCrnl;
                    } else if c == ',' {
                        fields.push(std::mem::take(&mut field));
                        state = S::StartField;
                    } else {
                        field.push(c);
                    }
                }
                S::InQuoted => {
                    if c == '"' {
                        state = S::QuoteInQuoted;
                    } else {
                        field.push(c);
                    }
                }
                S::QuoteInQuoted => {
                    if c == '"' {
                        field.push('"');
                        state = S::InQuoted;
                    } else if c == ',' {
                        fields.push(std::mem::take(&mut field));
                        state = S::StartField;
                    } else if c == '\n' || c == '\r' {
                        fields.push(std::mem::take(&mut field));
                        state = S::EatCrnl;
                    } else {
                        // Not strict: keep the character.
                        field.push(c);
                        state = S::InField;
                    }
                }
                S::EatCrnl => {
                    if c == '\n' || c == '\r' {
                    } else {
                        return Err(
                            "new-line character seen in unquoted field - do you need to open the file with newline=''?"
                                .into(),
                        );
                    }
                }
            }
        }
        // End of line (parse_process_char(EOL)).
        match state {
            S::StartRecord => {
                rows.push(std::mem::take(&mut fields));
            }
            S::EatCrnl => {
                rows.push(std::mem::take(&mut fields));
                state = S::StartRecord;
            }
            S::InQuoted => {
                // The record continues on the next line.
                continue;
            }
            S::StartField | S::InField | S::QuoteInQuoted => {
                fields.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut fields));
                state = S::StartRecord;
            }
        }
    }
    if state == S::InQuoted {
        // strict=False: EOF inside quotes ends the field.
        fields.push(std::mem::take(&mut field));
        rows.push(std::mem::take(&mut fields));
    }
    Ok(rows)
}

/// `csv.writer(out, lineterminator='\n').writerows(rows)` (QUOTE_MINIMAL).
pub fn csv_write(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in rows {
        let single_empty = row.len() == 1 && row[0].is_empty();
        let cells: Vec<String> = row
            .iter()
            .map(|f| {
                if single_empty || f.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", f.replace('"', "\"\""))
                } else {
                    f.clone()
                }
            })
            .collect();
        out.push_str(&cells.join(","));
        out.push('\n');
    }
    out
}

/// browser-use: CsvFile._normalize_csv
pub fn normalize_csv(raw: &str) -> Result<String, String> {
    let mut stripped = raw.trim_matches(['\n', '\r']).to_string();
    if stripped.is_empty() {
        return Ok(raw.to_string());
    }
    if !stripped.contains('\n') && stripped.contains("\\n") {
        stripped = stripped.replace("\\\"", "\"").replace("\\n", "\n");
    }
    let rows: Vec<Vec<String>> = csv_read(&stripped)?
        .into_iter()
        .filter(|r| !r.is_empty())
        .collect();
    if rows.is_empty() {
        return Ok(raw.to_string());
    }
    Ok(csv_write(&rows).trim_end_matches('\n').to_string())
}

// ---------------------------------------------------------------------------
// DOCX

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn xml_compatible(s: &str) -> bool {
    s.chars()
        .all(|c| matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}'))
}

/// browser-use: DocxFile.sync_to_disk_sync (python-docx `add_heading` /
/// `add_paragraph` per line).
pub fn docx_bytes(content: &str) -> Result<Vec<u8>, String> {
    let mut body = String::new();
    for line in content.split('\n') {
        if !xml_compatible(line) {
            return Err("All strings must be XML compatible: Unicode or ASCII, no NULL bytes or control characters".into());
        }
        if py_strip(line).is_empty() {
            body.push_str("<w:p/>");
            continue;
        }
        let (text, level) = split_heading(line);
        let style = level.map(|l| format!("<w:pPr><w:pStyle w:val=\"Heading{l}\"/></w:pPr>"));
        body.push_str("<w:p>");
        body.push_str(style.as_deref().unwrap_or(""));
        body.push_str("<w:r>");
        let shown = if level.is_some() { text } else { line };
        for (i, part) in shown.split('\t').enumerate() {
            if i > 0 {
                body.push_str("<w:tab/>");
            }
            if !part.is_empty() {
                body.push_str(&format!("<w:t xml:space=\"preserve\">{}</w:t>", xml_escape(part)));
            }
        }
        body.push_str("</w:r></w:p>");
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><w:body>{body}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1800\" w:bottom=\"1440\" w:left=\"1800\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
    );
    let heading = |n: u8, size: u8| {
        format!(
            "<w:style w:type=\"paragraph\" w:styleId=\"Heading{n}\"><w:name w:val=\"heading {n}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:pPr><w:keepNext/><w:spacing w:before=\"{}\" w:after=\"0\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:color w:val=\"365F91\"/><w:sz w:val=\"{size}\"/></w:rPr></w:style>",
            if n == 1 { 480 } else { 200 },
            n - 1
        )
    };
    let styles = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val=\"24\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"200\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/><w:qFormat/></w:style>{}{}{}<w:style w:type=\"paragraph\" w:styleId=\"Title\"><w:name w:val=\"Title\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:qFormat/><w:rPr><w:sz w:val=\"52\"/></w:rPr></w:style></w:styles>",
        heading(1, 28),
        heading(2, 26),
        heading(3, 22)
    );
    let entries: Vec<(&str, Vec<u8>)> = vec![
        ("[Content_Types].xml", b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/></Types>".to_vec()),
        ("_rels/.rels", b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>".to_vec()),
        ("word/_rels/document.xml.rels", b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>".to_vec()),
        ("word/document.xml", document.into_bytes()),
        ("word/styles.xml", styles.into_bytes()),
    ];
    Ok(zip_stored(&entries))
}

/// A zip archive with stored (uncompressed) entries.
pub fn zip_stored(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let crc32 = crate::browser::cft::crc32;
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let n = name.len() as u16;
        let size = data.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0x21, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&n.to_le_bytes());
        central.extend_from_slice(&[0; 12]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

/// One member of a zip archive, in memory.
pub fn unzip_member(zip: &[u8], wanted: &str) -> Result<Vec<u8>, String> {
    let u16le = |at: usize| zip.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32le = |at: usize| zip.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let eocd = (0..zip.len().saturating_sub(21))
        .rev()
        .find(|&i| u32le(i) == Some(0x0605_4b50))
        .ok_or("File is not a zip file")?;
    let entries = u16le(eocd + 10).ok_or("truncated")? as usize;
    let mut p = u32le(eocd + 16).ok_or("truncated")? as usize;
    for _ in 0..entries {
        if u32le(p) != Some(0x0201_4b50) {
            return Err("Bad magic number for central directory".into());
        }
        let method = u16le(p + 10).ok_or("truncated")?;
        let csize = u32le(p + 20).ok_or("truncated")? as usize;
        let usize_ = u32le(p + 24).ok_or("truncated")? as usize;
        let nlen = u16le(p + 28).ok_or("truncated")? as usize;
        let elen = u16le(p + 30).ok_or("truncated")? as usize;
        let clen = u16le(p + 32).ok_or("truncated")? as usize;
        let local = u32le(p + 42).ok_or("truncated")? as usize;
        let name = zip.get(p + 46..p + 46 + nlen).ok_or("truncated")?;
        p += 46 + nlen + elen + clen;
        if name != wanted.as_bytes() {
            continue;
        }
        let lnlen = u16le(local + 26).ok_or("truncated")? as usize;
        let lelen = u16le(local + 28).ok_or("truncated")? as usize;
        let start = local + 30 + lnlen + lelen;
        let raw = zip.get(start..start + csize).ok_or("truncated")?;
        return match method {
            0 => Ok(raw.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, usize_.max(1))
                .map_err(|e| format!("Error -3 while decompressing data: {e:?}")),
            m => Err(format!("That compression method is not supported: {m}")),
        };
    }
    Err(format!("\"There is no item named '{wanted}' in the archive\""))
}

fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else {
            break;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// python-docx `'\n'.join(p.text for p in Document(path).paragraphs)`:
/// body-level paragraphs (not inside tables), runs' `w:t` text with
/// `w:tab` as `\t` and `w:br`/`w:cr` as `\n`.
pub fn docx_text(bytes: &[u8]) -> Result<String, String> {
    let xml = unzip_member(bytes, "word/document.xml")?;
    let xml = String::from_utf8_lossy(&xml);
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"<(/?)([A-Za-z0-9_:]+)([^>]*?)(/?)>").unwrap());
    let mut paras: Vec<String> = Vec::new();
    let mut tbl_depth = 0usize;
    let mut cur: Option<String> = None;
    let mut in_t = false;
    let mut last = 0;
    for m in tag.captures_iter(&xml) {
        let whole = m.get(0).unwrap();
        if in_t {
            if let Some(c) = cur.as_mut() {
                c.push_str(&xml_unescape(&xml[last..whole.start()]));
            }
        }
        last = whole.end();
        let closing = &m[1] == "/";
        let name = &m[2];
        let selfclose = &m[4] == "/";
        match name {
            "w:tbl" if !closing && !selfclose => tbl_depth += 1,
            "w:tbl" if closing => tbl_depth = tbl_depth.saturating_sub(1),
            "w:p" if tbl_depth == 0 => {
                if selfclose {
                    paras.push(String::new());
                } else if closing {
                    if let Some(c) = cur.take() {
                        paras.push(c);
                    }
                } else {
                    cur = Some(String::new());
                }
            }
            "w:t" if tbl_depth == 0 => in_t = !closing && !selfclose,
            "w:tab" if tbl_depth == 0 && !closing => {
                if let Some(c) = cur.as_mut() {
                    c.push('\t');
                }
            }
            "w:br" | "w:cr" if tbl_depth == 0 && !closing => {
                if let Some(c) = cur.as_mut() {
                    c.push('\n');
                }
            }
            _ => {}
        }
    }
    Ok(paras.join("\n"))
}

// ---------------------------------------------------------------------------
// FileSystem

/// browser-use: FileSystem
#[derive(Debug, Clone)]
pub struct FileSystem {
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub files: IndexMap<String, FsFile>,
    pub extracted_content_count: usize,
}

fn valid_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r"^[a-zA-Z0-9_\-\.\(\) \x{{4e00}}-\x{{9fff}}]+\.({})\n?$",
            FILE_TYPES.join("|")
        ))
        .unwrap()
    })
}

impl FileSystem {
    /// browser-use: FileSystem.__init__(base_dir, create_default_files=True):
    /// wipes `base_dir/browseruse_agent_data` and creates `todo.md`.
    pub fn new(base_dir: &Path) -> std::io::Result<FileSystem> {
        std::fs::create_dir_all(base_dir)?;
        let data_dir = base_dir.join(DEFAULT_FILE_SYSTEM_PATH);
        if data_dir.exists() {
            std::fs::remove_dir_all(&data_dir)?;
        }
        std::fs::create_dir_all(&data_dir)?;
        let mut fs = FileSystem {
            base_dir: base_dir.to_path_buf(),
            data_dir,
            files: IndexMap::new(),
            extracted_content_count: 0,
        };
        let todo = FsFile::new("todo", "md");
        let _ = todo.sync_to_disk(&fs.data_dir);
        fs.files.insert("todo.md".into(), todo);
        Ok(fs)
    }

    /// browser-use: FileSystem.get_allowed_extensions
    pub fn get_allowed_extensions(&self) -> Vec<&'static str> {
        FILE_TYPES.to_vec()
    }

    /// browser-use: FileSystem._is_valid_filename
    pub fn is_valid_filename(file_name: &str) -> bool {
        let base = basename(file_name);
        if !valid_name_re().is_match(base) {
            return false;
        }
        let name_part = base.rsplit_once('.').map(|(n, _)| n).unwrap_or(base);
        !py_strip(name_part).is_empty()
    }

    /// browser-use: FileSystem.sanitize_filename
    pub fn sanitize_filename(file_name: &str) -> String {
        static BAD: OnceLock<Regex> = OnceLock::new();
        static DASHES: OnceLock<Regex> = OnceLock::new();
        let bad = BAD.get_or_init(|| Regex::new(r"[^a-zA-Z0-9_\-\.\(\)\x{4e00}-\x{9fff}]").unwrap());
        let dashes = DASHES.get_or_init(|| Regex::new(r"-{2,}").unwrap());
        let base = basename(file_name);
        let Some((name_part, ext)) = base.rsplit_once('.') else {
            return base.to_string();
        };
        let name_part = name_part.replace(' ', "-");
        let name_part = bad.replace_all(&name_part, "");
        let name_part = dashes.replace_all(&name_part, "-");
        let mut name_part = name_part.trim_matches(['-', '.']).to_string();
        if name_part.is_empty() {
            name_part = "file".into();
        }
        format!("{name_part}.{}", ext.to_lowercase())
    }

    /// browser-use: FileSystem._resolve_filename -> (resolved, was_changed)
    pub fn resolve_filename(file_name: &str) -> (String, bool) {
        let base_name = basename(file_name);
        let was_changed = base_name != file_name;
        if Self::is_valid_filename(base_name) {
            return (base_name.to_string(), was_changed);
        }
        let sanitized = Self::sanitize_filename(base_name);
        if sanitized != base_name && Self::is_valid_filename(&sanitized) {
            return (sanitized, true);
        }
        (base_name.to_string(), was_changed)
    }

    /// browser-use: FileSystem._parse_filename
    fn parse_filename(filename: &str) -> Option<(String, String)> {
        filename
            .rsplit_once('.')
            .map(|(n, e)| (n.to_string(), e.to_lowercase()))
    }

    /// browser-use: FileSystem.get_dir
    pub fn get_dir(&self) -> &Path {
        &self.data_dir
    }

    /// browser-use: FileSystem.get_file
    pub fn get_file(&self, full_filename: &str) -> Option<&FsFile> {
        let (resolved, _) = Self::resolve_filename(full_filename);
        if !Self::is_valid_filename(&resolved) {
            return None;
        }
        self.files.get(&resolved)
    }

    /// browser-use: FileSystem.list_files
    pub fn list_files(&self) -> Vec<String> {
        self.files.values().map(FsFile::full_name).collect()
    }

    /// browser-use: FileSystem.display_file
    pub fn display_file(&self, full_filename: &str) -> Option<String> {
        self.get_file(full_filename).map(FsFile::read)
    }

    /// browser-use: FileSystem.write_file
    pub fn write_file(&mut self, full_filename: &str, content: &str) -> String {
        let original = full_filename;
        let (resolved, was_sanitized) = Self::resolve_filename(full_filename);
        if !Self::is_valid_filename(&resolved) {
            return build_filename_error_message(full_filename, FILE_TYPES);
        }
        let full_filename = resolved;
        let (name, ext) = Self::parse_filename(&full_filename).unwrap_or_default();
        if !FILE_TYPES.contains(&ext.as_str()) {
            return format!(
                "Error: Could not write to file '{full_filename}'. Error: Invalid file extension '{ext}' for file '{full_filename}'."
            );
        }
        let is_new = !self.files.contains_key(&full_filename);
        let mut file = self
            .files
            .get(&full_filename)
            .cloned()
            .unwrap_or_else(|| FsFile::new(&name, &ext));
        let r = file
            .write_file_content(content)
            .and_then(|_| file.sync_to_disk(&self.data_dir));
        // The in-memory object is updated even when the disk write fails.
        if !is_new || r.is_ok() {
            if let Some(slot) = self.files.get_mut(&full_filename) {
                *slot = file.clone();
            }
        }
        match r {
            Ok(()) => {
                if is_new {
                    self.files.insert(full_filename.clone(), file);
                }
                let note = if was_sanitized {
                    format!(" (auto-corrected from '{original}')")
                } else {
                    String::new()
                };
                format!("Data written to file {full_filename} successfully.{note}")
            }
            Err(e) => e.message(&format!("Error: Could not write to file '{full_filename}'.")),
        }
    }

    /// browser-use: FileSystem.append_file
    pub fn append_file(&mut self, full_filename: &str, content: &str) -> String {
        let original = full_filename;
        let (resolved, was_sanitized) = Self::resolve_filename(full_filename);
        if !Self::is_valid_filename(&resolved) {
            return build_filename_error_message(full_filename, FILE_TYPES);
        }
        let full_filename = resolved;
        let Some(file) = self.files.get_mut(&full_filename) else {
            if was_sanitized {
                return format!(
                    "File '{full_filename}' not found. (Filename was auto-corrected from '{original}')"
                );
            }
            return format!("File '{full_filename}' not found.");
        };
        let r = file
            .append_file_content(content)
            .and_then(|_| file.sync_to_disk(&self.data_dir));
        match r {
            Ok(()) => {
                let note = if was_sanitized {
                    format!(" (auto-corrected from '{original}')")
                } else {
                    String::new()
                };
                format!("Data appended to file {full_filename} successfully.{note}")
            }
            Err(e) => e.message(&format!("Error: Could not append to file '{full_filename}'.")),
        }
    }

    /// browser-use: FileSystem.replace_file_str
    pub fn replace_file_str(&mut self, full_filename: &str, old_str: &str, new_str: &str) -> String {
        let original = full_filename;
        let (resolved, was_sanitized) = Self::resolve_filename(full_filename);
        if !Self::is_valid_filename(&resolved) {
            return build_filename_error_message(full_filename, FILE_TYPES);
        }
        let full_filename = resolved;
        if old_str.is_empty() {
            return "Error: Cannot replace empty string. Please provide a non-empty string to replace.".into();
        }
        let Some(file) = self.files.get_mut(&full_filename) else {
            if was_sanitized {
                return format!(
                    "File '{full_filename}' not found. (Filename was auto-corrected from '{original}')"
                );
            }
            return format!("File '{full_filename}' not found.");
        };
        let content = file.read();
        if !content.contains(old_str) {
            return format!("Error: Could not find the specified text in file {full_filename}.");
        }
        let content = content.replace(old_str, new_str);
        let r = file
            .write_file_content(&content)
            .and_then(|_| file.sync_to_disk(&self.data_dir));
        match r {
            Ok(()) => {
                let note = if was_sanitized {
                    format!(" (auto-corrected from '{original}')")
                } else {
                    String::new()
                };
                format!(
                    "Successfully replaced all occurrences of \"{old_str}\" with \"{new_str}\" in file {full_filename}{note}"
                )
            }
            Err(e) => e.message(&format!("Error: Could not replace string in file '{full_filename}'.")),
        }
    }

    /// browser-use: FileSystem.read_file_structured -> {'message', 'images'}
    pub fn read_file_structured(&self, full_filename: &str, external_file: bool) -> (String, Option<Value>) {
        if external_file {
            return read_external(full_filename);
        }
        let (resolved, was_sanitized) = Self::resolve_filename(full_filename);
        if !Self::is_valid_filename(&resolved) {
            return (build_filename_error_message(full_filename, FILE_TYPES), None);
        }
        let Some(file) = self.files.get(&resolved) else {
            if was_sanitized {
                return (
                    format!("File '{resolved}' not found. (Filename was auto-corrected from '{full_filename}')"),
                    None,
                );
            }
            return (format!("File '{full_filename}' not found."), None);
        };
        let content = file.read();
        let note = if was_sanitized {
            format!("Note: filename was auto-corrected from '{full_filename}' to '{resolved}'. ")
        } else {
            String::new()
        };
        (format!("{note}Read from file {resolved}.\n<content>\n{content}\n</content>"), None)
    }
}

/// Text mode read: UTF-8 with universal newlines.
fn read_text(path: &str) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| io_kind(&e, path))?;
    let text = String::from_utf8(bytes).map_err(|e| {
        let pos = e.utf8_error().valid_up_to();
        let b = e.as_bytes()[pos];
        format!(
            "Error: Could not read file '{path}'. 'utf-8' codec can't decode byte 0x{b:02x} in position {pos}: invalid start byte"
        )
    })?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn io_kind(e: &std::io::Error, path: &str) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("Error: File '{path}' not found."),
        std::io::ErrorKind::PermissionDenied => format!("Error: Permission denied to read file '{path}'."),
        _ => format!(
            "Error: Could not read file '{path}'. {}",
            py_os_error(e, Path::new(path))
        ),
    }
}

fn read_external(full_filename: &str) -> (String, Option<Value>) {
    let Some((_, ext)) = full_filename.rsplit_once('.').map(|(n, e)| (n, e.to_lowercase())) else {
        return (
            format!("Error: Invalid filename format {full_filename}. Must be alphanumeric with a supported extension."),
            None,
        );
    };
    let special = ["docx", "pdf", "jpg", "jpeg", "png", "gif", "webp"];
    if FILE_TYPES.contains(&ext.as_str()) && !special.contains(&ext.as_str()) {
        return match read_text(full_filename) {
            Ok(content) => (
                format!("Read from file {full_filename}.\n<content>\n{content}\n</content>"),
                None,
            ),
            Err(m) => (m, None),
        };
    }
    let read_bytes = |p: &str| std::fs::read(p).map_err(|e| io_kind(&e, p));
    match ext.as_str() {
        "docx" => match read_bytes(full_filename).and_then(|b| {
            docx_text(&b).map_err(|e| format!("Error: Could not read file '{full_filename}'. {e}"))
        }) {
            Ok(content) => (
                format!("Read from file {full_filename}.\n<content>\n{content}\n</content>"),
                None,
            ),
            Err(m) => (m, None),
        },
        "pdf" => match read_bytes(full_filename) {
            Ok(b) => match super::pdfread::page_texts(&b) {
                Ok(pages) => (pdf_message(full_filename, &pages), None),
                Err(e) => (format!("Error: Could not read file '{full_filename}'. {e}"), None),
            },
            Err(m) => (m, None),
        },
        "jpg" | "jpeg" | "png" | "gif" | "webp" => match read_bytes(full_filename) {
            Ok(b) => {
                let data = base64::engine::general_purpose::STANDARD.encode(b);
                (
                    format!("Read image file {full_filename}."),
                    Some(json!([{"name": basename(full_filename), "data": data}])),
                )
            }
            Err(m) => (m, None),
        },
        _ => (
            format!("Error: Cannot read file {full_filename} as {ext} extension is not supported."),
            None,
        ),
    }
}

/// The PDF branch of `read_file_structured` (60000-char budget with the
/// IDF page prioritization).
pub fn pdf_message(full_filename: &str, pages: &[String]) -> String {
    const MAX_CHARS: usize = 60000;
    let num_pages = pages.len();
    let clen = |s: &str| s.chars().count();
    let total_chars: usize = pages.iter().map(|t| clen(t)).sum();
    if total_chars <= MAX_CHARS {
        let parts: Vec<String> = pages
            .iter()
            .enumerate()
            .filter(|(_, t)| !py_strip(t).is_empty())
            .map(|(i, t)| format!("--- Page {} ---\n{t}", i + 1))
            .collect();
        return format!(
            "Read from file {full_filename} ({num_pages} pages, {} chars).\n<content>\n{}\n</content>",
            thousands(total_chars as u64),
            parts.join("\n\n")
        );
    }
    static WORD: OnceLock<Regex> = OnceLock::new();
    let word = WORD.get_or_init(|| Regex::new(r"\b[a-zA-Z]{4,}\b").unwrap());
    let mut word_pages: std::collections::HashMap<String, usize> = Default::default();
    let mut page_words: Vec<std::collections::HashSet<String>> = Vec::new();
    for t in pages {
        let lower = t.to_lowercase();
        let words: std::collections::HashSet<String> =
            word.find_iter(&lower).map(|m| m.as_str().to_string()).collect();
        for w in &words {
            *word_pages.entry(w.clone()).or_default() += 1;
        }
        page_words.push(words);
    }
    let mut scores: Vec<(usize, f64)> = page_words
        .iter()
        .enumerate()
        .map(|(i, ws)| {
            let s: f64 = ws
                .iter()
                .map(|w| (num_pages as f64 / word_pages[w] as f64).ln())
                .sum();
            (i + 1, s)
        })
        .collect();
    // sorted(key=-score) is stable.
    scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut priority = vec![1usize];
    for (p, _) in &scores {
        if !priority.contains(p) {
            priority.push(*p);
        }
    }
    for p in 1..=num_pages {
        if !priority.contains(&p) {
            priority.push(p);
        }
    }
    let mut parts: Vec<(usize, String)> = Vec::new();
    let mut used = 0usize;
    let mut included = Vec::new();
    for p in priority {
        let Some(text) = pages.get(p - 1) else {
            continue;
        };
        if py_strip(text).is_empty() {
            continue;
        }
        let header = format!("--- Page {p} ---\n");
        let suffix = "\n[...truncated]";
        let remaining = MAX_CHARS.saturating_sub(used);
        let min_useful = clen(&header) + clen(suffix) + 50;
        if remaining < min_useful {
            break;
        }
        let mut content = format!("{header}{text}");
        if clen(&content) > remaining {
            content = content.chars().take(remaining - clen(suffix)).collect::<String>() + suffix;
        }
        used += clen(&content);
        parts.push((p, content));
        included.push(p);
        if used >= MAX_CHARS {
            break;
        }
    }
    parts.sort_by_key(|(p, _)| *p);
    let extracted = parts.into_iter().map(|(_, c)| c).collect::<Vec<_>>().join("\n\n");
    let not_shown = num_pages - included.len();
    let note = if not_shown > 0 {
        let skipped: Vec<usize> = (1..=num_pages).filter(|p| !included.contains(p)).collect();
        let shown: Vec<String> = skipped.iter().take(10).map(|p| p.to_string()).collect();
        format!(
            "\n\n[Showing {} of {num_pages} pages. Skipped pages: [{}]{}. Use extract with start_from_char to read further into the file.]",
            included.len(),
            shown.join(", "),
            if skipped.len() > 10 { "..." } else { "" }
        )
    } else {
        String::new()
    };
    format!(
        "Read from file {full_filename} ({num_pages} pages, {} chars total).\n<content>\n{extracted}{note}\n</content>",
        thousands(total_chars as u64)
    )
}

// ---------------------------------------------------------------------------
// The session's FileSystem

/// `S['file_system']`, kept in `DaemonState::ext`.
#[derive(Default)]
pub struct FileSystemSlot {
    fs: Mutex<Option<FileSystem>>,
}

impl FileSystemSlot {
    /// Install a fresh FileSystem (`/start`: `FileSystem(base_dir=FS_DIR)`).
    pub fn install(&self, fs: FileSystem) {
        *self.fs.lock().unwrap() = Some(fs);
    }
    pub fn clear(&self) {
        *self.fs.lock().unwrap() = None;
    }
    /// Run `f` on the FileSystem, creating it (as `/start` would) under the
    /// parent of `data_dir` if none is installed yet.
    pub fn with<R>(&self, data_dir: &Path, f: impl FnOnce(&mut FileSystem) -> R) -> R {
        let mut g = self.fs.lock().unwrap();
        if g.is_none() {
            let base = data_dir.parent().unwrap_or(data_dir).to_path_buf();
            let fs = FileSystem::new(&base).unwrap_or(FileSystem {
                base_dir: base.clone(),
                data_dir: base.join(DEFAULT_FILE_SYSTEM_PATH),
                files: IndexMap::new(),
                extracted_content_count: 0,
            });
            *g = Some(fs);
        }
        f(g.as_mut().unwrap())
    }
}

/// The FileSystem of this dispatch.
pub fn with_fs<R>(ctx: &ActionCtx, f: impl FnOnce(&mut FileSystem) -> R) -> R {
    let slot: Arc<FileSystemSlot> = ctx.state.ext::<FileSystemSlot>();
    slot.with(&ctx.file_system_dir, f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_rules() {
        assert!(FileSystem::is_valid_filename("notes.md"));
        assert!(FileSystem::is_valid_filename("a (1).txt"));
        assert!(!FileSystem::is_valid_filename("a.MD"));
        assert!(!FileSystem::is_valid_filename(" .md"));
        assert_eq!(FileSystem::sanitize_filename("My File!!.TXT"), "My-File.txt");
        assert_eq!(FileSystem::sanitize_filename("--.md"), "file.md");
        assert_eq!(FileSystem::resolve_filename("../x.md"), ("x.md".into(), true));
        assert_eq!(FileSystem::resolve_filename("a.MD"), ("a.md".into(), true));
        assert_eq!(
            build_filename_error_message("x.zip", FILE_TYPES),
            "Error: Cannot write binary/image file 'x.zip'. The write_file tool only supports text-based files. Supported extensions: .md, .txt, .json, .jsonl, .csv, .pdf, .docx, .html, .xml, .png, .gif, .jpg, .jpeg, .webp. For screenshots, the browser automatically captures them - do not try to save screenshots as files."
        );
        assert!(build_filename_error_message("noext", FILE_TYPES).starts_with("Error: Filename 'noext' has no extension."));
    }

    #[test]
    fn csv_like_python() {
        assert_eq!(normalize_csv("a,b\n1,\"x, y\"\n").unwrap(), "a,b\n1,\"x, y\"");
        assert_eq!(normalize_csv("a,\"b\"\"c\"\n\n\nd").unwrap(), "a,\"b\"\"c\"\nd");
        assert_eq!(normalize_csv("h1,h2\\nv1,\\\"q\\\"").unwrap(), "h1,h2\nv1,q");
        assert_eq!(normalize_csv("\n\n").unwrap(), "\n\n");
        assert_eq!(normalize_csv("a,b\"c\n").unwrap(), "a,\"b\"\"c\"");
    }

    #[test]
    fn filesystem_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let mut fs = FileSystem::new(tmp.path()).unwrap();
        assert!(tmp.path().join("browseruse_agent_data/todo.md").exists());
        assert_eq!(fs.write_file("notes.md", "hello"), "Data written to file notes.md successfully.");
        assert_eq!(fs.append_file("notes.md", " world"), "Data appended to file notes.md successfully.");
        assert_eq!(
            fs.read_file_structured("notes.md", false).0,
            "Read from file notes.md.\n<content>\nhello world\n</content>"
        );
        assert_eq!(
            fs.replace_file_str("notes.md", "world", "there"),
            "Successfully replaced all occurrences of \"world\" with \"there\" in file notes.md"
        );
        assert_eq!(fs.append_file("nope.md", "x"), "File 'nope.md' not found.");
        assert_eq!(
            fs.write_file("my notes.md", "x"),
            "Data written to file my notes.md successfully."
        );
        assert_eq!(
            fs.write_file("bad!.md", "x"),
            "Data written to file bad.md successfully. (auto-corrected from 'bad!.md')"
        );
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
        assert_eq!(fs.write_file("p.png", png), "Data written to file p.png successfully.");
        assert!(std::fs::read(tmp.path().join("browseruse_agent_data/p.png")).unwrap().starts_with(b"\x89PNG"));
        assert_eq!(fs.display_file("p.png").unwrap(), "[binary png file, 70 bytes]");
        assert!(fs.write_file("q.png", "aGVsbG8=").contains("wrong magic bytes"));
        assert_eq!(fs.write_file("d.docx", "# Title\nbody\n\nmore"), "Data written to file d.docx successfully.");
        let docx = std::fs::read(tmp.path().join("browseruse_agent_data/d.docx")).unwrap();
        assert_eq!(docx_text(&docx).unwrap(), "Title\nbody\n\nmore");
        assert_eq!(fs.write_file("r.pdf", "# Report\n\n- item **bold**\nplain"), "Data written to file r.pdf successfully.");
        let pdf = std::fs::read(tmp.path().join("browseruse_agent_data/r.pdf")).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        let pages = super::super::pdfread::page_texts(&pdf).unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages[0].contains("Report") && pages[0].contains("bold"), "{pages:?}");
    }

    #[test]
    fn splitlines_like_python() {
        assert_eq!(py_splitlines("a\r\nb\rc\n"), vec!["a", "b", "c"]);
        assert_eq!(py_splitlines("a\n\nb"), vec!["a", "", "b"]);
        assert!(py_splitlines("").is_empty());
    }
}
