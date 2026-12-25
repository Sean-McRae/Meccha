use super::{Part, Scene, MAX_TRIANGLES};
use std::collections::HashMap;

pub(super) fn read(bytes: &[u8]) -> Result<Scene, String> {
    let count = bytes.get(80..84).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let fits = count.is_some_and(|n| n.checked_mul(50).and_then(|n| n.checked_add(84)).is_some_and(|n| n <= bytes.len()));
    // Some programs begin a binary file with the word of the text form too.
    let text = bytes.starts_with(b"solid") && !(fits && count.is_some_and(|n| n > 0 && 84 + n * 50 == bytes.len()));
    let mut scene = Scene { format: "STL", up: 2, ..Default::default() };
    let mut put = Welder::default();
    if text {
        let text = String::from_utf8_lossy(bytes);
        let mut corners = Vec::with_capacity(3);
        for line in text.lines() {
            let mut words = line.split_whitespace();
            match words.next() {
                Some("solid") => put.start(&words.collect::<Vec<_>>().join(" ")),
                Some("vertex") => corners.push([0; 3].map(|_: i32| words.next().and_then(|w| w.parse().ok()).unwrap_or(f32::NAN))),
                Some("endfacet") => {
                    if let [a, b, c] = corners[..] {
                        put.face([a, b, c])?;
                    }
                    corners.clear();
                }
                _ => {}
            }
        }
    } else {
        let n = count.ok_or("too short to be an STL file")?;
        if !fits {
            return Err(format!("cut short: it announces {n} faces and has room for {}", (bytes.len() - 84) / 50));
        }
        put.start("");
        for face in bytes[84..84 + n * 50].chunks_exact(50) {
            let f = |at: usize| f32::from_le_bytes([face[at], face[at + 1], face[at + 2], face[at + 3]]);
            put.face([12, 24, 36].map(|at| [f(at), f(at + 4), f(at + 8)]))?;
        }
    }
    scene.parts = put.parts;
    scene.parts.retain(|p| !p.tris.is_empty());
    Ok(scene)
}

#[derive(Default)]
struct Welder {
    parts: Vec<Part>,
    seen: HashMap<[u32; 3], u32>,
    faces: usize,
}

impl Welder {
    fn start(&mut self, name: &str) {
        let n = self.parts.len();
        if n < super::MAX_PARTS {
            self.seen.clear();
            self.parts.push(Part { name: name.to_string(), shape: n, ..Default::default() });
        }
    }
    fn face(&mut self, corners: [[f32; 3]; 3]) -> Result<(), String> {
        if self.parts.is_empty() {
            self.start("");
        }
        self.faces += 1;
        if self.faces > MAX_TRIANGLES {
            return Err(format!("more than {MAX_TRIANGLES} faces; reduce it first"));
        }
        let part = self.parts.last_mut().unwrap();
        let ids = corners.map(|p| {
            *self.seen.entry(p.map(|v| (v + 0.0).to_bits())).or_insert_with(|| {
                part.points.push(p);
                part.points.len() as u32 - 1
            })
        });
        part.tris.push(ids);
        Ok(())
    }
}
