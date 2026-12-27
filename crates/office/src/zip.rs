//! The container of Office files, and the links between its parts.

use crate::xml::El;
use std::collections::HashMap;

const MAX_UNZIPPED: usize = 64 * 1024 * 1024;

/// The entries of a ZIP archive (stored and deflated; no ZIP64).
pub struct Zip<'a> {
    bytes: &'a [u8],
    entries: Vec<(String, u16, usize, usize, usize)>, // name, method, local offset, compressed, uncompressed
}

impl<'a> Zip<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let le16 = |at: usize| -> Option<usize> { bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize) };
        let le32 = |at: usize| -> Option<usize> { bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize) };
        let search_from = bytes.len().saturating_sub(22 + 65_535);
        let eocd = (search_from..bytes.len().saturating_sub(21)).rev().find(|&i| bytes[i..].starts_with(b"PK\x05\x06")).ok_or("no end-of-archive record")?;
        let count = le16(eocd + 10).ok_or("truncated")?;
        let mut at = le32(eocd + 16).ok_or("truncated")?;
        let mut entries = Vec::new();
        for _ in 0..count {
            if !bytes.get(at..).is_some_and(|b| b.starts_with(b"PK\x01\x02")) {
                return Err("damaged central directory".into());
            }
            let method = le16(at + 10).ok_or("truncated")? as u16;
            let compressed = le32(at + 20).ok_or("truncated")?;
            let size = le32(at + 24).ok_or("truncated")?;
            let name_len = le16(at + 28).ok_or("truncated")?;
            let extra = le16(at + 30).ok_or("truncated")?;
            let comment = le16(at + 32).ok_or("truncated")?;
            let local = le32(at + 42).ok_or("truncated")?;
            let name = String::from_utf8_lossy(bytes.get(at + 46..at + 46 + name_len).ok_or("truncated")?).to_string();
            if compressed == 0xffff_ffff || local == 0xffff_ffff {
                return Err("ZIP64 archives are not supported".into());
            }
            entries.push((name, method, local, compressed, size));
            at += 46 + name_len + extra + comment;
        }
        Ok(Zip { bytes, entries })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.0.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|e| e.0 == name)
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let (_, method, local, compressed, size) = self.entries.iter().find(|e| e.0 == name)?;
        let b = self.bytes;
        if !b.get(*local..local + 30)?.starts_with(b"PK\x03\x04") || *size > MAX_UNZIPPED {
            return None;
        }
        let name_len = u16::from_le_bytes([b[local + 26], b[local + 27]]) as usize;
        let extra = u16::from_le_bytes([b[local + 28], b[local + 29]]) as usize;
        let start = local + 30 + name_len + extra;
        let data = b.get(start..start + compressed)?;
        match method {
            0 => Some(data.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_UNZIPPED).ok(),
            _ => None,
        }
    }

    pub fn text(&self, name: &str) -> Option<String> {
        self.read(name).map(|b| String::from_utf8_lossy(&b).to_string())
    }

    /// A part as a tree.
    pub fn tree(&self, name: &str) -> Option<El> {
        self.text(name).map(|t| El::parse(&t))
    }

    /// Where a part's links lead.
    pub fn links(&self, part: &str) -> Links {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels = self.tree(&if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") }).unwrap_or_default();
        let mut links = Links::default();
        for r in rels.children("Relationship") {
            let (Some(id), Some(target)) = (r.get("Id"), r.get("Target")) else { continue };
            let kind = r.get("Type").unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
            let outside = r.get("TargetMode") == Some("External");
            links.list.push((kind, if outside { String::new() } else { joined(dir, target) }));
            links.ids.insert(id.to_string(), links.list.len() - 1);
        }
        links
    }
}

fn joined(dir: &str, target: &str) -> String {
    if let Some(whole) = target.strip_prefix('/') {
        return whole.to_string();
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for p in target.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

#[derive(Default, Clone)]
pub struct Links {
    list: Vec<(String, String)>,
    ids: HashMap<String, usize>,
}

impl Links {
    /// The part an id leads to; none for one outside the file.
    pub fn to(&self, id: &str) -> Option<&str> {
        self.ids.get(id).map(|&i| self.list[i].1.as_str()).filter(|t| !t.is_empty())
    }

    /// The first part of a kind.
    pub fn of(&self, kind: &str) -> Option<&str> {
        self.list.iter().find(|(k, t)| k == kind && !t.is_empty()).map(|(_, t)| t.as_str())
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod testkit {
    /// A ZIP with these parts, uncompressed.
    pub fn zip(parts: &[(&str, &str)]) -> Vec<u8> {
        let (mut out, mut list) = (Vec::new(), Vec::new());
        for (name, body) in parts {
            let at = out.len() as u32;
            let sizes = |v: &mut Vec<u8>| {
                v.extend([0u8; 4]);
                v.extend((body.len() as u32).to_le_bytes());
                v.extend((body.len() as u32).to_le_bytes());
                v.extend((name.len() as u16).to_le_bytes());
            };
            out.extend(b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0");
            sizes(&mut out);
            out.extend([0, 0]);
            out.extend(name.as_bytes());
            out.extend(body.as_bytes());
            list.extend(b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0");
            sizes(&mut list);
            list.extend([0u8; 12]);
            list.extend(at.to_le_bytes());
            list.extend(name.as_bytes());
        }
        let at = out.len() as u32;
        out.extend(&list);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend((parts.len() as u16).to_le_bytes());
        out.extend((parts.len() as u16).to_le_bytes());
        out.extend((list.len() as u32).to_le_bytes());
        out.extend(at.to_le_bytes());
        out.extend([0, 0]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_from_part_to_part() {
        let rels = r#"<Relationships><Relationship Id="rId1" Type="http://x/slideLayout" Target="../slideLayouts/slideLayout2.xml"/><Relationship Id="rId2" Type="http://x/image" Target="/ppt/media/a.png"/><Relationship Id="rId3" Type="http://x/hyperlink" Target="https://a.example" TargetMode="External"/></Relationships>"#;
        let bytes = testkit::zip(&[("ppt/slides/_rels/slide1.xml.rels", rels), ("ppt/slides/slide1.xml", "<a/>")]);
        let zip = Zip::parse(&bytes).unwrap();
        let links = zip.links("ppt/slides/slide1.xml");
        assert_eq!((links.to("rId1"), links.to("rId2"), links.to("rId3")), (Some("ppt/slideLayouts/slideLayout2.xml"), Some("ppt/media/a.png"), None));
        assert_eq!(links.of("image"), Some("ppt/media/a.png"));
        assert_eq!(zip.links("ppt/other.xml").of("image"), None);
        assert_eq!((base64(b"f"), base64(b"fo"), base64(b"foo")), ("Zg==".into(), "Zm8=".into(), "Zm9v".into()));
    }
}
