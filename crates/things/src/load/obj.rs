use super::{fill, texture, Beside, Material, Part, Scene, MAX_POINTS, MAX_TRIANGLES};
use crate::geo::wide;
use std::collections::HashMap;

pub(super) fn read(bytes: &[u8], beside: &Beside) -> Result<Scene, String> {
    let text = String::from_utf8_lossy(bytes);
    // Objects are the parts; a file without them is split by its groups.
    let by = if text.lines().any(|l| l.starts_with("o ")) { "o" } else { "g" };
    let (mut v, mut vt, mut vn, mut vc) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut scene = Scene { format: "OBJ", up: 1, parts: vec![Part::default()], ..Default::default() };
    let mut names: HashMap<String, u16> = HashMap::new();
    let mut seen: HashMap<[usize; 3], u32> = HashMap::new();
    let (mut material, mut faces, mut spent, mut libraries) = (0u16, 0usize, 0u64, 0);
    let (mut corners, mut filled) = (Vec::new(), Vec::new());
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let mut joined;
        let mut line = line.trim();
        if line.ends_with('\\') {
            joined = line.trim_end_matches('\\').to_string();
            for next in lines.by_ref() {
                joined.push_str(next.trim().trim_end_matches('\\'));
                if !next.trim_end().ends_with('\\') {
                    break;
                }
            }
            line = &joined;
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let numbers = || rest.split_whitespace().map(|w| w.parse::<f32>().unwrap_or(f32::NAN));
        match word {
            "v" => {
                let n: Vec<f32> = numbers().take(7).collect();
                if n.len() < 3 {
                    return Err("a point with fewer than three numbers".into());
                }
                v.push([n[0], n[1], n[2]]);
                if n.len() >= 6 {
                    vc.resize(v.len() - 1, [190; 3]);
                    vc.push([n[3], n[4], n[5]].map(|c| (c * 255.0) as u8));
                }
                if v.len() > MAX_POINTS {
                    return Err(format!("more than {MAX_POINTS} points; reduce it first"));
                }
            }
            "vt" => {
                let mut n = numbers();
                vt.push([n.next().unwrap_or(0.0), 1.0 - n.next().unwrap_or(0.0)]);
            }
            "vn" => {
                let mut n = numbers();
                vn.push([0; 3].map(|_: i32| n.next().unwrap_or(0.0)));
            }
            "f" => {
                corners.clear();
                for word in rest.split_whitespace() {
                    let mut ids = word.split('/').map(|w| w.parse::<i64>().unwrap_or(0));
                    // Counted from 1, or back from the last one; 0 is none.
                    let mut id = |n: usize| match ids.next().unwrap_or(0) {
                        i if i > 0 => i as usize,
                        i if i < 0 => (n as i64 + 1 + i).max(0) as usize,
                        _ => 0,
                    };
                    corners.push([id(v.len()), id(vt.len()), id(vn.len())]);
                }
                filled.clear();
                if corners.len() == 3 {
                    filled.push([0, 1, 2]);
                } else {
                    let at: Vec<_> = corners.iter().map(|c| v.get(c[0].wrapping_sub(1)).map_or([f64::NAN; 3], |p| wide(*p))).collect();
                    fill(&at, &mut filled);
                }
                faces += filled.len();
                if faces > MAX_TRIANGLES {
                    return Err(format!("more than {MAX_TRIANGLES} faces; reduce it first"));
                }
                let part = scene.parts.last_mut().unwrap();
                for t in &filled {
                    let ids = t.map(|k| {
                        let c = corners[k];
                        *seen.entry(c).or_insert_with(|| {
                            let i = c[0].wrapping_sub(1);
                            part.points.push(v.get(i).copied().unwrap_or([f32::NAN; 3]));
                            if !vt.is_empty() {
                                part.uvs.push(vt.get(c[1].wrapping_sub(1)).copied().unwrap_or([0.0; 2]));
                            }
                            if !vn.is_empty() {
                                part.normals.push(vn.get(c[2].wrapping_sub(1)).copied().unwrap_or([0.0; 3]));
                            }
                            if !vc.is_empty() {
                                part.colors.push(vc.get(i).copied().unwrap_or([190; 3]));
                            }
                            part.points.len() as u32 - 1
                        })
                    });
                    part.tris.push(ids);
                    part.materials.push(material);
                }
            }
            _ if word == by => {
                seen.clear();
                let n = scene.parts.len();
                match scene.parts.last_mut() {
                    Some(last) if last.tris.is_empty() => last.name = rest.to_string(),
                    _ if n < super::MAX_PARTS => scene.parts.push(Part { name: rest.to_string(), shape: n, ..Default::default() }),
                    _ => {}
                }
            }
            "usemtl" => {
                let next = scene.materials.len().min(u16::MAX as usize) as u16;
                material = *names.entry(rest.to_string()).or_insert(next);
                if material as usize == scene.materials.len() && scene.materials.len() < u16::MAX as usize {
                    scene.materials.push(Material { name: super::clean(rest), ..Default::default() });
                }
            }
            "mtllib" if libraries < 16 => match { libraries += 1; beside.open(rest.trim()) } {
                Ok(bytes) => library(&String::from_utf8_lossy(&bytes), beside, &mut scene, &mut names, &mut spent),
                Err(why) => scene.notes.push(format!("Its material file {:?} is missing, so its colors are not known: {why}.", super::clean(rest))),
            },
            _ => {}
        }
    }
    scene.parts.retain(|p| !p.tris.is_empty());
    if scene.parts.is_empty() {
        return Err("it holds no faces".into());
    }
    Ok(scene)
}

fn library(text: &str, beside: &Beside, scene: &mut Scene, names: &mut HashMap<String, u16>, spent: &mut u64) {
    let mut at = None;
    for line in text.lines() {
        let (word, rest) = line.trim().split_once(char::is_whitespace).unwrap_or((line.trim(), ""));
        let rest = rest.trim();
        if word == "newmtl" {
            if scene.materials.len() >= u16::MAX as usize {
                return;
            }
            names.insert(rest.to_string(), scene.materials.len() as u16);
            scene.materials.push(Material { name: super::clean(rest), ..Default::default() });
            at = Some(scene.materials.len() - 1);
        }
        let Some(i) = at else { continue };
        let numbers: Vec<f32> = rest.split_whitespace().map_while(|w| w.parse().ok()).collect();
        match (word, &numbers[..]) {
            ("Pm", [m]) => scene.materials[i].metal = m.clamp(0.0, 1.0),
            ("Pr", [r]) => scene.materials[i].rough = r.clamp(0.0, 1.0),
            ("Kd", [r, g, b, ..]) => scene.materials[i].color = [*r, *g, *b].map(|c| (c.clamp(0.0, 1.0) * 255.0) as u8),
            ("d", [d, ..]) => scene.materials[i].alpha = *d,
            ("map_Kd" | "map_Bump" | "bump", _) if (scene.materials[i].texture.is_none() || word == "map_Kd") && scene.textures.len() < super::MAX_TEXTURES => {
                // Options come before the name; a name may hold spaces.
                let name = if rest.starts_with('-') { rest.split_whitespace().last().unwrap_or("") } else { rest };
                let found = match beside.open(name).and_then(|b| texture(name, &b, spent).ok_or("it is not a picture read here".into())) {
                    Ok(found) => found,
                    Err(why) => {
                        scene.notes.push(format!("The picture {:?} of material {:?} is missing: {why}.", super::clean(name), scene.materials[i].name));
                        continue;
                    }
                };
                scene.textures.push(found);
                scene.materials[i].texture = Some(scene.textures.len() - 1);
                scene.materials[i].shows_color = word == "map_Kd";
            }
            _ => {}
        }
    }
}
