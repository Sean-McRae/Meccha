use super::{fill, Part, Scene, MAX_POINTS, MAX_TRIANGLES};
use crate::geo::wide;

struct Property {
    name: String,
    /// The kind of its length, for a list.
    list: Option<Kind>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

fn kind(word: Option<&str>) -> Result<Kind, String> {
    Ok(match word.unwrap_or("") {
        "char" | "int8" => Kind::I8,
        "uchar" | "uint8" => Kind::U8,
        "short" | "int16" => Kind::I16,
        "ushort" | "uint16" => Kind::U16,
        "int" | "int32" => Kind::I32,
        "uint" | "uint32" => Kind::U32,
        "float" | "float32" => Kind::F32,
        "double" | "float64" => Kind::F64,
        other => return Err(format!("a property of unknown kind {other:?}")),
    })
}

struct Body<'a> {
    left: &'a [u8],
    words: Option<std::str::SplitAsciiWhitespace<'a>>,
    big: bool,
}

impl Body<'_> {
    fn next(&mut self, kind: Kind) -> Result<f64, String> {
        const SHORT: &str = "cut short: it announces more than it holds";
        if let Some(words) = &mut self.words {
            return words.next().ok_or(SHORT)?.parse().map_err(|_| "a word where a number belongs".to_string());
        }
        let n = match kind {
            Kind::I8 | Kind::U8 => 1,
            Kind::I16 | Kind::U16 => 2,
            Kind::I32 | Kind::U32 | Kind::F32 => 4,
            Kind::F64 => 8,
        };
        let (now, rest) = self.left.split_at_checked(n).ok_or(SHORT)?;
        self.left = rest;
        let mut b = [0u8; 8];
        for (i, v) in now.iter().enumerate() {
            b[if self.big { n - 1 - i } else { i }] = *v;
        }
        Ok(match kind {
            Kind::I8 => b[0] as i8 as f64,
            Kind::U8 => b[0] as f64,
            Kind::I16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Kind::U16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Kind::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Kind::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Kind::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Kind::F64 => f64::from_le_bytes(b),
        })
    }
}

pub(super) fn read(bytes: &[u8]) -> Result<Scene, String> {
    let head = &bytes[..bytes.len().min(1 << 20)];
    let end = head.windows(10).position(|w| w == b"end_header").ok_or("no end to its header")?;
    let start = end + bytes[end..].iter().position(|b| *b == b'\n').ok_or("nothing after its header")? + 1;
    let header = String::from_utf8_lossy(&bytes[..end]);
    let mut elements: Vec<(String, usize, Vec<Property>)> = Vec::new();
    let mut format = "";
    for line in header.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["format", f, ..] => format = f,
            ["element", name, n] => elements.push((name.to_string(), n.parse().map_err(|_| "an element without a count")?, Vec::new())),
            ["property", "list", n, k, name] => elements.last_mut().ok_or("a property of nothing")?.2.push(Property { name: name.into(), list: Some(kind(Some(n))?), kind: kind(Some(k))? }),
            ["property", k, name] => elements.last_mut().ok_or("a property of nothing")?.2.push(Property { name: name.into(), list: None, kind: kind(Some(k))? }),
            _ => {}
        }
    }
    let text = match format {
        "ascii" => Some(std::str::from_utf8(&bytes[start..]).map_err(|_| "its text is not readable")?.split_ascii_whitespace()),
        "binary_little_endian" | "binary_big_endian" => None,
        other => return Err(format!("written as {other:?}, which is not a known PLY form")),
    };
    let mut body = Body { left: &bytes[start..], words: text, big: format == "binary_big_endian" };
    let mut part = Part::default();
    for (name, count, properties) in &elements {
        if properties.is_empty() {
            continue;
        }
        if *count > bytes.len() {
            return Err("cut short: it announces more than it holds".into());
        }
        let spot = |names: &[&str]| properties.iter().position(|p| names.contains(&p.name.as_str()));
        let (xyz, normal, uv, color) = (
            [spot(&["x"]), spot(&["y"]), spot(&["z"])],
            [spot(&["nx"]), spot(&["ny"]), spot(&["nz"])],
            [spot(&["s", "u", "texture_u"]), spot(&["t", "v", "texture_v"])],
            [spot(&["red", "r", "diffuse_red"]), spot(&["green", "g", "diffuse_green"]), spot(&["blue", "b", "diffuse_blue"])],
        );
        let corners_at = spot(&["vertex_indices", "vertex_index"]);
        let (mut row, mut list, mut filled) = (vec![0.0f64; properties.len()], Vec::new(), Vec::new());
        for _ in 0..*count {
            for (i, property) in properties.iter().enumerate() {
                match property.list {
                    None => row[i] = body.next(property.kind)?,
                    Some(length) => {
                        let n = body.next(length)?;
                        if !(0.0..=1e6).contains(&n) {
                            return Err("a face with an impossible number of corners".into());
                        }
                        let keep = Some(i) == corners_at;
                        if keep {
                            list.clear();
                        }
                        for _ in 0..n as usize {
                            let v = body.next(property.kind)?;
                            if keep {
                                list.push(if v >= 0.0 { v as u32 } else { u32::MAX });
                            }
                        }
                    }
                }
            }
            if name == "vertex" {
                if part.points.len() >= MAX_POINTS {
                    return Err(format!("more than {MAX_POINTS} points; reduce it first"));
                }
                part.points.push(xyz.map(|i| i.map_or(0.0, |i| row[i] as f32)));
                if let [Some(x), Some(y), Some(z)] = normal {
                    part.normals.push([x, y, z].map(|i| row[i] as f32));
                }
                if let [Some(u), Some(v)] = uv {
                    part.uvs.push([row[u] as f32, 1.0 - row[v] as f32]);
                }
                if let [Some(r), Some(g), Some(b)] = color {
                    let whole = properties[r].kind == Kind::U8;
                    part.colors.push([r, g, b].map(|i| if whole { row[i] as u8 } else { (row[i] * 255.0) as u8 }));
                }
            } else if name == "face" && corners_at.is_some() {
                filled.clear();
                if list.len() == 3 {
                    filled.push([0, 1, 2]);
                } else {
                    let corners: Vec<_> = list.iter().map(|i| part.points.get(*i as usize).map_or([f64::NAN; 3], |p| wide(*p))).collect();
                    fill(&corners, &mut filled);
                }
                part.tris.extend(filled.iter().map(|t| t.map(|k| list[k])));
                if part.tris.len() > MAX_TRIANGLES {
                    return Err(format!("more than {MAX_TRIANGLES} faces; reduce it first"));
                }
            }
        }
    }
    if part.points.is_empty() {
        return Err("it holds no points".into());
    }
    Ok(Scene { format: "PLY", up: 1, parts: vec![part], ..Default::default() })
}
