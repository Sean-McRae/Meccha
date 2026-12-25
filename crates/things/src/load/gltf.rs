//! glTF 2.0, as text or binary: the node tree with every copy placed, bent
//! by its skeleton as it stands, also with packed-down (quantized) numbers.

use super::{clean, texture, Beside, Camera, Material, Part, Scene, MAX_PARTS, MAX_POINTS, MAX_TEXTURES, MAX_TRIANGLES};
use crate::geo::{add, cross, mul, unit, wide, P};
use serde_json::Value;

pub(super) fn binary(bytes: &[u8], beside: &Beside) -> Result<Scene, String> {
    let n = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if n(4) != Some(2) {
        return Err("glTF version 1, which is no longer in use; export it again as glTF 2.0".into());
    }
    let (mut at, mut json, mut bin) = (12, None, None);
    while let (Some(size), Some(kind)) = (n(at), bytes.get(at + 4..at + 8)) {
        let body = size.checked_add(at + 8).and_then(|end| bytes.get(at + 8..end)).ok_or("cut short: a piece of it is missing")?;
        match kind {
            b"JSON" if json.is_none() => json = Some(body),
            b"BIN\0" if bin.is_none() => bin = Some(body),
            _ => {}
        }
        at += 8 + size;
    }
    Reader::open(json.ok_or("no description inside")?, bin, beside)?.scene("GLB")
}

pub(super) fn text(bytes: &[u8], beside: &Beside) -> Result<Scene, String> {
    Reader::open(bytes, None, beside)?.scene("glTF")
}

/// Columns, as glTF writes them.
type Matrix = [[f64; 4]; 4];
const SAME: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 4]; 4];
    for (c, column) in out.iter_mut().enumerate() {
        for (r, v) in column.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn turn(m: &Matrix, v: P) -> P {
    [0, 1, 2].map(|r| m[0][r] * v[0] + m[1][r] * v[1] + m[2][r] * v[2])
}

fn place(m: &Matrix, v: P) -> P {
    add(turn(m, v), [m[3][0], m[3][1], m[3][2]])
}

fn axis(m: &Matrix, c: usize) -> P {
    [m[c][0], m[c][1], m[c][2]]
}

fn mirrored(m: &Matrix) -> bool {
    crate::geo::dot(cross(axis(m, 0), axis(m, 1)), axis(m, 2)) < 0.0
}

struct Reader<'a> {
    json: Value,
    buffers: Vec<std::borrow::Cow<'a, [u8]>>,
    beside: &'a Beside,
    /// Numbers read so far: files can name the same bytes again and again.
    spent: usize,
}

/// One shape of the file, before it is placed.
#[derive(Default)]
struct Shape {
    part: Part,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
}

fn index(v: &Value) -> Option<usize> {
    v.as_u64().map(|n| n as usize)
}

fn floats<const N: usize>(v: &Value) -> Option<[f64; N]> {
    let list = v.as_array().filter(|l| l.len() == N)?;
    let mut out = [0.0; N];
    for (o, v) in out.iter_mut().zip(list) {
        *o = v.as_f64()?;
    }
    Some(out)
}

fn base64(text: &str) -> Vec<u8> {
    let (mut out, mut held, mut bits) = (Vec::with_capacity(text.len() / 4 * 3), 0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        held = held << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    out
}

impl<'a> Reader<'a> {
    fn open(json: &[u8], bin: Option<&'a [u8]>, beside: &'a Beside) -> Result<Reader<'a>, String> {
        let json: Value = serde_json::from_slice(json).map_err(|e| format!("its description is not valid JSON: {e}"))?;
        let mut me = Reader { json, buffers: Vec::new(), beside, spent: 0 };
        let packed = me.json["extensionsRequired"].as_array().into_iter().flatten().filter_map(Value::as_str).find(|e| ["KHR_draco_mesh_compression", "EXT_meshopt_compression", "KHR_meshopt_compression"].contains(e));
        if let Some(packed) = packed {
            return Err(format!("its shapes are packed with {packed}, which is not unpacked here. Save it once without compression (in Blender: import it, export glTF with Compression off) and measure that."));
        }
        let list: Vec<Value> = me.json["buffers"].as_array().cloned().unwrap_or_default();
        let mut whole = 0;
        for (i, buffer) in list.iter().enumerate() {
            let bytes = match buffer["uri"].as_str() {
                None if i == 0 && bin.is_some() => std::borrow::Cow::Borrowed(bin.unwrap()),
                None => std::borrow::Cow::Borrowed(&[][..]),
                Some(uri) => std::borrow::Cow::Owned(me.fetch(uri).map_err(|e| format!("its shapes are in the data file {:?}, which was not opened: {e}", clean(uri)))?),
            };
            whole += bytes.len();
            if whole > super::MAX_BYTES as usize {
                return Err("its data files are too large together".into());
            }
            me.buffers.push(bytes);
        }
        Ok(me)
    }

    fn fetch(&self, uri: &str) -> Result<Vec<u8>, String> {
        match uri.strip_prefix("data:") {
            Some(data) => data.split_once(";base64,").map(|d| base64(d.1)).ok_or("it is written in a way not read here".into()),
            None => self.beside.open(uri),
        }
    }

    fn view(&self, view: &Value) -> Option<(&[u8], usize)> {
        let view = self.json["bufferViews"].get(index(view)?)?;
        let from = index(&view["byteOffset"]).unwrap_or(0);
        let bytes = self.buffers.get(index(&view["buffer"])?)?.get(from..from.checked_add(index(&view["byteLength"])?)?)?;
        Some((bytes, index(&view["byteStride"]).unwrap_or(0)))
    }

    /// `count` rows of `N` numbers; whole numbers are spread over 0 to 1
    /// where the file says so.
    fn rows<const N: usize>(&mut self, accessor: &Value) -> Result<Vec<[f32; N]>, String> {
        const BAD: &str = "a list of numbers in it reaches past its data";
        let a = index(accessor).and_then(|i| self.json["accessors"].get(i)).cloned().ok_or("it names a list of numbers that is not there")?;
        let count = index(&a["count"]).unwrap_or(0);
        let wide = match a["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4" | "MAT2") => 4,
            Some("MAT4") => 16,
            _ => return Err("a list of numbers of unknown shape".into()),
        };
        self.spent = self.spent.saturating_add(count);
        if count > MAX_POINTS || self.spent > MAX_POINTS * 8 {
            return Err(format!("more than {MAX_POINTS} points; reduce it first"));
        }
        let read = |bytes: &[u8], stride: usize, kind: u64, normalized: bool, wide: usize, count: usize| -> Option<Vec<[f32; N]>> {
            let size = match kind {
                5120 | 5121 => 1,
                5122 | 5123 => 2,
                5125 | 5126 => 4,
                _ => return None,
            };
            let step = if stride == 0 { size * wide } else { stride };
            if count > 0 && (count - 1).checked_mul(step)?.checked_add(size * wide)? > bytes.len() {
                return None;
            }
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let row = &bytes[i * step..i * step + size * wide];
                let mut values = [0.0f32; N];
                if N == 4 && wide == 3 {
                    values[3] = 1.0;
                }
                for (k, v) in values.iter_mut().enumerate().take(wide) {
                    let b = &row[k * size..];
                    let (value, top) = match kind {
                        5120 => (b[0] as i8 as f32, 127.0),
                        5121 => (b[0] as f32, 255.0),
                        5122 => (i16::from_le_bytes([b[0], b[1]]) as f32, 32767.0),
                        5123 => (u16::from_le_bytes([b[0], b[1]]) as f32, 65535.0),
                        // Indices: exact as bits, not as a rounded number.
                        5125 => (f32::from_bits(u32::from_le_bytes([b[0], b[1], b[2], b[3]])), 1.0),
                        _ => (f32::from_le_bytes([b[0], b[1], b[2], b[3]]), 1.0),
                    };
                    *v = if normalized { (value / top).max(-1.0) } else { value };
                }
                out.push(values);
            }
            Some(out)
        };
        let kind = a["componentType"].as_u64().unwrap_or(0);
        let normalized = a["normalized"].as_bool().unwrap_or(false);
        let from = index(&a["byteOffset"]).unwrap_or(0);
        let mut out = match self.view(&a["bufferView"]) {
            Some((bytes, stride)) => read(bytes.get(from..).ok_or(BAD)?, stride, kind, normalized, wide, count).ok_or(BAD)?,
            None if a["bufferView"].is_null() => vec![[0.0; N]; count],
            None => return Err(BAD.into()),
        };
        if let Some(n) = index(&a["sparse"]["count"]).filter(|n| *n <= count) {
            let sparse = &a["sparse"];
            let part = |v: &Value| Some(self.view(&v["bufferView"])?.0.get(index(&v["byteOffset"]).unwrap_or(0)..)?);
            let (ids, new) = (part(&sparse["indices"]).ok_or(BAD)?, part(&sparse["values"]).ok_or(BAD)?);
            let id_size = match sparse["indices"]["componentType"].as_u64() {
                Some(5121) => 1,
                Some(5123) => 2,
                _ => 4,
            };
            for (i, row) in read(new, 0, kind, normalized, wide, n).ok_or(BAD)?.into_iter().enumerate() {
                let id = ids.get(i * id_size..(i + 1) * id_size).ok_or(BAD)?.iter().rev().fold(0usize, |a, b| a << 8 | *b as usize);
                *out.get_mut(id).ok_or(BAD)? = row;
            }
        }
        Ok(out)
    }

    fn indices(&mut self, accessor: &Value) -> Result<Vec<u32>, String> {
        let long = index(accessor).and_then(|i| self.json["accessors"].get(i)).is_some_and(|a| a["componentType"] == 5125);
        Ok(self.rows::<1>(accessor)?.into_iter().map(|[v]| if long { v.to_bits() } else { v as u32 }).collect())
    }

    fn shape(&mut self, i: usize, skipped: &mut usize) -> Result<Shape, String> {
        let mesh = self.json["meshes"].get(i).cloned().ok_or("it places a shape that is not there")?;
        let mut shape = Shape { part: Part { name: mesh["name"].as_str().unwrap_or("").to_string(), shape: i, ..Default::default() }, ..Default::default() };
        for piece in mesh["primitives"].as_array().into_iter().flatten() {
            let mode = piece["mode"].as_u64().unwrap_or(4);
            let has = &piece["attributes"];
            if !(4..=6).contains(&mode) || has["POSITION"].is_null() {
                *skipped += 1;
                continue;
            }
            let part = &mut shape.part;
            let base = part.points.len();
            let points = self.rows::<3>(&has["POSITION"])?;
            let n = points.len();
            if base + n > MAX_POINTS {
                return Err(format!("more than {MAX_POINTS} points; reduce it first"));
            }
            part.points.extend(points);
            // Lists stay as long as the points once any piece has them.
            fn fit<T: Clone>(list: &mut Vec<T>, new: Option<Vec<T>>, base: usize, n: usize, none: T) {
                if let Some(new) = new {
                    list.resize(base, none.clone());
                    list.extend(new);
                    list.resize(base + n, none);
                } else if !list.is_empty() {
                    list.resize(base + n, none);
                }
            }
            let get = |name: &str| (!has[name].is_null()).then(|| has[name].clone());
            let (normal, uv, color, joints, weights) = (get("NORMAL"), get("TEXCOORD_0"), get("COLOR_0"), get("JOINTS_0"), get("WEIGHTS_0"));
            fit(&mut part.normals, normal.map(|a| self.rows::<3>(&a)).transpose()?, base, n, [0.0; 3]);
            fit(&mut part.uvs, uv.map(|a| self.rows::<2>(&a)).transpose()?, base, n, [0.0; 2]);
            let color = color.map(|a| self.rows::<3>(&a)).transpose()?.map(|c| c.into_iter().map(|c| c.map(screen)).collect());
            fit(&mut part.colors, color, base, n, [255; 3]);
            fit(&mut shape.joints, joints.map(|a| self.rows::<4>(&a)).transpose()?.map(|j| j.into_iter().map(|j| j.map(|v| v as u16)).collect()), base, n, [0; 4]);
            fit(&mut shape.weights, weights.map(|a| self.rows::<4>(&a)).transpose()?, base, n, [0.0; 4]);
            let ids: Vec<u32> = if piece["indices"].is_null() { (0..n as u32).collect() } else { self.indices(&piece["indices"])? };
            let part = &mut shape.part;
            let before = part.tris.len();
            let shift = |t: [u32; 3]| t.map(|v| v.saturating_add(base as u32));
            match mode {
                4 => part.tris.extend(ids.chunks_exact(3).map(|t| shift([t[0], t[1], t[2]]))),
                5 => part.tris.extend(ids.windows(3).enumerate().map(|(i, t)| shift(if i % 2 == 0 { [t[0], t[1], t[2]] } else { [t[1], t[0], t[2]] }))),
                _ => part.tris.extend(ids.windows(2).skip(1).map(|t| shift([ids[0], t[0], t[1]]))),
            }
            if part.tris.len() > MAX_TRIANGLES {
                return Err(format!("more than {MAX_TRIANGLES} faces; reduce it first"));
            }
            // One past the file's own materials is the plain one.
            let plain = self.json["materials"].as_array().map_or(0, Vec::len);
            let material = index(&piece["material"]).unwrap_or(plain).min(plain).min(u16::MAX as usize) as u16;
            part.materials.resize(before, 0);
            part.materials.resize(part.tris.len(), material);
        }
        Ok(shape)
    }

    fn matrix(node: &Value) -> Matrix {
        if let Some(m) = floats::<16>(&node["matrix"]) {
            return [0, 1, 2, 3].map(|c| [m[c * 4], m[c * 4 + 1], m[c * 4 + 2], m[c * 4 + 3]]);
        }
        let t = floats::<3>(&node["translation"]).unwrap_or([0.0; 3]);
        let [x, y, z, w] = floats::<4>(&node["rotation"]).unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let s = floats::<3>(&node["scale"]).unwrap_or([1.0; 3]);
        let column = |v: P, s: f64| [v[0] * s, v[1] * s, v[2] * s, 0.0];
        [
            column([1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)], s[0]),
            column([2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)], s[1]),
            column([2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)], s[2]),
            [t[0], t[1], t[2], 1.0],
        ]
    }

    fn scene(mut self, format: &'static str) -> Result<Scene, String> {
        let mut scene = Scene { format, metres: true, up: 1, animations: self.json["animations"].as_array().map_or(0, Vec::len), ..Default::default() };
        self.looks(&mut scene);
        let nodes: Vec<Value> = self.json["nodes"].as_array().cloned().unwrap_or_default();
        let ids = |v: &Value| v.as_array().into_iter().flatten().filter_map(index).collect::<Vec<_>>();
        let first = index(&self.json["scene"]).unwrap_or(0);
        let roots = match self.json["scenes"].get(first) {
            Some(s) => ids(&s["nodes"]),
            None => (0..nodes.len()).collect(),
        };
        // Every node stands in one place; one named twice, or inside itself, is taken once.
        let mut world: Vec<Option<Matrix>> = vec![None; nodes.len()];
        let mut open: Vec<(usize, Matrix)> = roots.iter().rev().map(|r| (*r, SAME)).collect();
        let mut order = Vec::new();
        while let Some((i, above)) = open.pop() {
            if i >= nodes.len() || world[i].is_some() {
                continue;
            }
            let here = times(&above, &Self::matrix(&nodes[i]));
            world[i] = Some(here);
            order.push(i);
            open.extend(ids(&nodes[i]["children"]).into_iter().rev().map(|c| (c, here)));
        }
        let (mut shapes, mut skipped, mut placed) = (std::collections::HashMap::new(), 0, (0usize, 0usize));
        for i in order {
            let (node, here) = (&nodes[i], world[i].unwrap());
            let name = node["name"].as_str().unwrap_or("");
            if let Some(camera) = index(&node["camera"]).and_then(|c| self.json["cameras"].get(c)) {
                let (p, o) = (&camera["perspective"], &camera["orthographic"]);
                let flat = camera["type"] == "orthographic";
                let half = if flat { o["ymag"].as_f64().unwrap_or(1.0) } else { (p["yfov"].as_f64().unwrap_or(0.8).clamp(0.001, 3.1) / 2.0).tan() };
                let aspect = if flat { o["xmag"].as_f64().map(|x| x / half) } else { p["aspectRatio"].as_f64() };
                scene.cameras.push(Camera {
                    name: clean(if name.is_empty() { camera["name"].as_str().unwrap_or("") } else { name }),
                    at: axis(&here, 3),
                    right: unit(axis(&here, 0)),
                    up: unit(axis(&here, 1)),
                    back: unit(axis(&here, 2)),
                    half: half.abs().max(1e-6),
                    flat,
                    aspect: aspect.filter(|a| (0.05..20.0).contains(a)),
                });
            }
            let Some(mesh) = index(&node["mesh"]) else { continue };
            if !shapes.contains_key(&mesh) {
                shapes.insert(mesh, self.shape(mesh, &mut skipped)?);
            }
            let bones = index(&node["skin"]).and_then(|s| self.json["skins"].get(s)).cloned();
            let bones = match bones {
                Some(skin) => {
                    let still = if skin["inverseBindMatrices"].is_null() { Vec::new() } else { self.rows::<16>(&skin["inverseBindMatrices"])? };
                    let bone = |(k, j): (usize, usize)| {
                        let own = still.get(k).map_or(SAME, |m| [0, 1, 2, 3].map(|c| [0, 1, 2, 3].map(|r| m[c * 4 + r] as f64)));
                        times(&world.get(j).copied().flatten().unwrap_or(SAME), &own)
                    };
                    ids(&skin["joints"]).into_iter().enumerate().map(bone).collect()
                }
                None => Vec::new(),
            };
            let shape = &shapes[&mesh];
            placed = (placed.0 + shape.part.tris.len(), placed.1 + shape.part.points.len());
            if scene.parts.len() >= MAX_PARTS || placed.0 > MAX_TRIANGLES || placed.1 > MAX_POINTS {
                return Err(format!("with every copy placed it has more than {MAX_TRIANGLES} faces or {MAX_PARTS} parts; reduce it first"));
            }
            let named = if name.is_empty() { shape.part.name.clone() } else { name.to_string() };
            scene.parts.push(put(shape, named, &here, &bones));
        }
        if skipped > 0 {
            scene.notes.push(format!("{skipped} pieces are only lines or points and are not measured."));
        }
        if nodes.iter().any(|n| !n["extensions"]["EXT_mesh_gpu_instancing"].is_null()) {
            scene.notes.push("Some shapes are repeated by EXT_mesh_gpu_instancing; one of each is measured.".into());
        }
        if scene.parts.iter().all(|p| p.tris.is_empty()) {
            return Err("it holds no faces".into());
        }
        scene.parts.retain(|p| !p.tris.is_empty());
        Ok(scene)
    }

    fn looks(&mut self, scene: &mut Scene) {
        let mut spent = 0;
        let images = self.json["images"].as_array().cloned().unwrap_or_default();
        let mut found: Vec<Option<usize>> = Vec::new();
        for (i, image) in images.iter().take(MAX_TEXTURES).enumerate() {
            let uri = image["uri"].as_str();
            let bytes = match uri {
                Some(uri) => self.fetch(uri),
                None => self.view(&image["bufferView"]).map(|v| v.0.to_vec()).ok_or("it is not there".into()),
            };
            let name = image["name"].as_str().or(uri.filter(|u| !u.starts_with("data:"))).map_or(format!("picture {}", i + 1), str::to_string);
            let read = bytes.and_then(|b| texture(&name, &b, &mut spent).ok_or("it is not a picture read here".into()));
            if let Err(why) = &read {
                scene.notes.push(format!("The picture {:?} is missing: {why}.", clean(&name)));
            }
            found.push(read.ok().map(|t| {
                scene.textures.push(t);
                scene.textures.len() - 1
            }));
        }
        let source = |info: &Value| {
            let t = self.json["textures"].get(index(&info["index"])?)?;
            let id = index(&t["source"]).or_else(|| t["extensions"].as_object()?.values().find_map(|e| index(&e["source"])))?;
            found.get(id).copied().flatten()
        };
        let mut bumpy = false;
        for m in self.json["materials"].as_array().into_iter().flatten().take(u16::MAX as usize - 1) {
            let pbr = &m["pbrMetallicRoughness"];
            let glossy = &m["extensions"]["KHR_materials_pbrSpecularGlossiness"];
            let slots = [&pbr["baseColorTexture"], &glossy["diffuseTexture"], &m["normalTexture"], &pbr["metallicRoughnessTexture"], &m["emissiveTexture"]];
            let used = slots.iter().enumerate().find_map(|(k, s)| Some((k, *s, source(s)?)));
            let base = floats::<4>(&pbr["baseColorFactor"]).or_else(|| floats::<4>(&glossy["diffuseFactor"])).unwrap_or([1.0; 4]);
            let glow = floats::<3>(&m["emissiveFactor"]).unwrap_or([0.0; 3]);
            let mode = m["alphaMode"].as_str().unwrap_or("OPAQUE");
            let clear = m["extensions"]["KHR_materials_transmission"]["transmissionFactor"].as_f64().unwrap_or(0.0);
            // The middle of its picture says how dull and how much metal it is.
            let grain = source(&pbr["metallicRoughnessTexture"]).and_then(|t| scene.textures[t].small.as_ref()).map_or([1.0; 2], |p| {
                let small = image::imageops::thumbnail(p, 1, 1);
                [small.get_pixel(0, 0)[2] as f32 / 255.0, small.get_pixel(0, 0)[1] as f32 / 255.0]
            });
            let much = |key: &str, k: usize| if glossy.is_null() { pbr[key].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) as f32 * grain[k] } else { [0.0, 0.5][k] };
            bumpy |= !m["normalTexture"].is_null();
            scene.materials.push(Material {
                name: clean(m["name"].as_str().unwrap_or("")),
                color: [0, 1, 2].map(|k| screen((base[k] + glow[k]).min(1.0) as f32)),
                alpha: if clear > 0.5 { 0.3 } else if mode == "BLEND" { base[3] as f32 } else { 1.0 },
                metal: much("metallicFactor", 0),
                rough: much("roughnessFactor", 1),
                cutout: mode != "OPAQUE",
                double_sided: m["doubleSided"].as_bool().unwrap_or(false),
                texture: used.map(|u| u.2),
                shows_color: used.is_some_and(|u| u.0 < 2),
                tile: used.and_then(|u| floats::<2>(&u.1["extensions"]["KHR_texture_transform"]["scale"])).map_or([1.0; 2], |s| s.map(|v| v as f32)),
            });
        }
        scene.materials.push(Material::default());
        if bumpy {
            scene.notes.push("Fine relief that is only in a normal picture is not drawn.".into());
        }
    }
}

/// From light to the number a screen shows.
fn screen(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8
}

fn put(shape: &Shape, name: String, here: &Matrix, bones: &[Matrix]) -> Part {
    let from = &shape.part;
    let mut part = Part { name, shape: from.shape, uvs: from.uvs.clone(), colors: from.colors.clone(), materials: from.materials.clone(), tris: from.tris.clone(), ..Default::default() };
    let bent = !bones.is_empty() && shape.weights.len() == from.points.len() && shape.joints.len() == from.points.len();
    let at = |i: usize| -> Matrix {
        if !bent {
            return *here;
        }
        let mut m = [[0.0; 4]; 4];
        let all: f64 = shape.weights[i].iter().map(|w| *w as f64).sum();
        for (j, w) in shape.joints[i].iter().zip(shape.weights[i]) {
            let (bone, w) = (bones.get(*j as usize).unwrap_or(&SAME), w as f64 / all.max(1e-9));
            (0..4).for_each(|c| (0..4).for_each(|r| m[c][r] += bone[c][r] * w));
        }
        m
    };
    part.points = from.points.iter().enumerate().map(|(i, p)| place(&at(i), wide(*p)).map(|v| v as f32)).collect();
    part.normals = from.normals.iter().enumerate().map(|(i, n)| {
        // Normals keep square to a surface that is stretched.
        let (m, n) = (at(i), wide(*n));
        let (x, y, z) = (axis(&m, 0), axis(&m, 1), axis(&m, 2));
        let side = if mirrored(&m) { -1.0 } else { 1.0 };
        unit(mul(add(add(mul(cross(y, z), n[0]), mul(cross(z, x), n[1])), mul(cross(x, y), n[2])), side)).map(|v| v as f32)
    }).collect();
    // A mirrored copy is drawn with its faces turned back; do as they do.
    if !bent && mirrored(here) {
        part.tris.iter_mut().for_each(|t| t.swap(1, 2));
    }
    part
}
