use super::*;
use serde_json::json;
use std::path::PathBuf;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("meccha-things-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        std::fs::write(self.0.join(name), bytes).unwrap();
        self.0.join(name)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Mesh = (Vec<[f32; 3]>, Vec<[u32; 3]>);

/// A box by its middle and size, faces out.
fn block(c: [f32; 3], s: [f32; 3]) -> Mesh {
    let p = (0..8).map(|i| [0, 1, 2].map(|k| c[k] + s[k] * if i >> k & 1 == 1 { 0.5 } else { -0.5 })).collect();
    (p, vec![[0, 2, 3], [0, 3, 1], [4, 5, 7], [4, 7, 6], [0, 1, 5], [0, 5, 4], [2, 6, 7], [2, 7, 3], [0, 4, 6], [0, 6, 2], [1, 3, 7], [1, 7, 5]])
}

fn obj(parts: &[(&str, Mesh)]) -> String {
    let (mut out, mut base) = (String::new(), 1);
    for (name, (points, faces)) in parts {
        out += &format!("o {name}\n");
        points.iter().for_each(|p| out += &format!("v {} {} {}\n", p[0], p[1], p[2]));
        faces.iter().for_each(|f| out += &format!("f {} {} {}\n", f[0] + base, f[1] + base, f[2] + base));
        base += points.len() as u32;
    }
    out
}

/// A GLB of parts, each with a place, plus whatever else its JSON should say.
fn glb(parts: &[(&str, Mesh)], more: impl Fn(&mut serde_json::Value)) -> Vec<u8> {
    let mut bin: Vec<u8> = Vec::new();
    let (mut views, mut accessors, mut meshes, mut nodes) = (vec![], vec![], vec![], vec![]);
    for (name, (points, faces)) in parts {
        let uv: Vec<[f32; 2]> = points.iter().map(|p| [p[0], p[1]]).collect();
        for (bytes, count, kind, shape) in [
            (points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>(), points.len(), 5126, "VEC3"),
            (uv.iter().flatten().flat_map(|v| v.to_le_bytes()).collect(), points.len(), 5126, "VEC2"),
            (faces.iter().flatten().flat_map(|v| v.to_le_bytes()).collect(), faces.len() * 3, 5125, "SCALAR"),
        ] {
            views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len()}));
            accessors.push(json!({"bufferView": views.len() - 1, "componentType": kind, "count": count, "type": shape}));
            bin.extend(bytes);
        }
        let n = accessors.len();
        meshes.push(json!({"primitives": [{"attributes": {"POSITION": n - 3, "TEXCOORD_0": n - 2}, "indices": n - 1}]}));
        nodes.push(json!({"name": name, "mesh": meshes.len() - 1}));
    }
    let roots: Vec<usize> = (0..nodes.len()).collect();
    let mut all = json!({"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": roots}], "nodes": nodes, "meshes": meshes, "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": bin.len()}]});
    more(&mut all);
    let mut text = all.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = b"glTF\x02\0\0\0".to_vec();
    out.extend(((12 + 8 + text.len() + 8 + bin.len()) as u32).to_le_bytes());
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    out
}

fn text_of(path: &Path) -> String {
    measure(path, &Options::default()).unwrap().text
}

#[test]
fn a_clean_box_is_the_same_facts_in_every_format() {
    let dir = Dir::new("formats");
    let (points, faces) = block([0.0, 1.0, 0.0], [1.0, 2.0, 3.0]);
    let corner = |f: &[u32; 3]| f.map(|i| points[i as usize]);
    let mut stl = vec![0u8; 80];
    stl.extend((faces.len() as u32).to_le_bytes());
    for f in &faces {
        stl.extend([0u8; 12]);
        corner(f).iter().flatten().for_each(|v| stl.extend(v.to_le_bytes()));
        stl.extend([0u8; 2]);
    }
    let words = faces.iter().map(|f| format!("facet normal 0 0 0\nouter loop\n{}endloop\nendfacet\n", corner(f).map(|p| format!("vertex {} {} {}\n", p[0], p[1], p[2])).concat())).collect::<String>();
    let ply = format!("ply\nformat ascii 1.0\nelement vertex 8\nproperty float x\nproperty float y\nproperty float z\nelement face 12\nproperty list uchar int vertex_indices\nend_header\n{}{}",
        points.iter().map(|p| format!("{} {} {}\n", p[0], p[1], p[2])).collect::<String>(), faces.iter().map(|f| format!("3 {} {} {}\n", f[0], f[1], f[2])).collect::<String>());
    let part = [("Box", (points.clone(), faces.clone()))];
    let files = [dir.put("a.obj", obj(&part)), dir.put("a.glb", glb(&part, |_| ())), dir.put("a.stl", &stl), dir.put("b.stl", format!("solid box\n{words}endsolid box\n")), dir.put("a.ply", ply)];
    for file in &files {
        let r = measure(file, &Options::default()).unwrap();
        assert!(r.text.contains("12 triangles") && r.text.contains("every one is closed") && r.text.contains("same way out"), "{}: {}", file.display(), r.text);
        assert!(r.text.contains("(-0.500, 0.000, -1.500) to (0.500, 2.000, 1.500)"), "{}", r.text);
        assert!(r.picture.is_some_and(|p| p.starts_with(b"\x89PNG")));
        assert!(compare(&files[0], file, &Options::default()).unwrap().same, "{}", file.display());
    }
    assert!(text_of(&files[1]).contains("x 1 m × y 2 m (up) × z 3 m") && text_of(&files[2]).contains("names no unit"));
}

#[test]
fn holes_and_turned_faces_are_found_and_placed() {
    let dir = Dir::new("walls");
    let mut open = block([0.0; 3], [2.0; 3]);
    open.1.truncate(10); // the side at x = 1 is gone
    let mut turned = block([5.0, 0.0, 0.0], [2.0; 3]);
    turned.1[3].swap(0, 1);
    let mut inward = block([10.0, 0.0, 0.0], [2.0; 3]);
    inward.1.iter_mut().for_each(|f| f.swap(0, 1));
    let sheet = (vec![[14.0, -1.0, 0.0], [16.0, -1.0, 0.0], [16.0, 1.0, 0.0], [14.0, 1.0, 0.0]], vec![[0, 1, 2], [0, 2, 3]]);
    let t = text_of(&dir.put("a.obj", obj(&[("Open", open), ("Turned", turned), ("Inward", inward), ("Sheet", sheet)])));
    assert!(t.contains("Holes: \"Open\" 1 hole (largest 8 around, at (1.000, 0.000, 0.000))"), "{t}");
    assert!(t.contains("\"Turned\" 1 of 12") && t.contains("\"Inward\" is inside out") && !t.contains("\"Open\" 1 of"), "{t}");
    assert!(t.contains("Without thickness") && t.contains(": \"Sheet\"."), "{t}");
}

#[test]
fn parts_that_float_cross_or_share_a_place_are_told_apart() {
    let dir = Dir::new("contacts");
    let file = dir.put("a.glb", glb(&[
        ("Table", block([0.0, 0.5, 0.0], [2.0, 1.0, 2.0])),
        ("Cup", block([0.5, 1.1, 0.5], [0.2, 0.2, 0.2])),
        ("Lamp", block([-0.5, 1.45, 0.0], [0.4, 0.8, 0.4])),
        ("Pole", block([0.0, 0.5, 0.95], [0.1, 3.0, 0.3])),
        ("Core", block([0.0, 0.4, 0.0], [0.2, 0.2, 0.2])),
        ("Decal", block([1.2, 0.5, 0.0], [1.0, 1.0, 0.5])),
    ], |_| ()));
    let t = text_of(&file);
    let line = |key: &str| t.lines().find(|l| l.contains(key)).unwrap_or_else(|| panic!("{key}: {t}")).to_string();
    // The pole reaches lowest; the rest is held up by the table it goes through.
    assert!(line("\"Lamp\" at").contains("5 cm from the nearest thing, \"Table\""), "{t}");
    assert!(!t.contains("  \"Cup\" at"), "{t}");
    assert!(line("Wholly inside").contains("\"Core\" in \"Table\""), "{t}");
    assert!(line("\"Pole\" into").contains("\"Table\": 20 cm deep"), "{t}");
    assert!(line("exactly the same place").contains("\"Decal\""), "{t}");
}

#[test]
fn a_camera_tells_what_is_hidden_cut_off_and_tiny() {
    let dir = Dir::new("camera");
    let parts = [("Wall", block([0.0, 0.0, 0.0], [2.0, 2.0, 0.1])), ("Behind", block([0.0, 0.0, -1.0], [0.5, 0.5, 0.5])), ("Edge", block([3.5, 0.0, 0.0], [1.6, 0.5, 0.5])), ("Speck", block([-2.0, 0.0, 0.0], [0.02, 0.02, 0.02])), ("Away", block([0.0, 0.0, 30.0], [1.0; 3]))];
    let file = dir.put("a.glb", glb(&parts, |all| {
        all["cameras"] = json!([{"type": "perspective", "perspective": {"yfov": 0.7, "aspectRatio": 1.5, "znear": 0.1}}]);
        all["nodes"].as_array_mut().unwrap().push(json!({"name": "Shot", "camera": 0, "translation": [0.0, 0.0, 6.0]}));
        all["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(5));
    }));
    let t = text_of(&file);
    let line = |key: &str| t.lines().find(|l| l.starts_with(key)).unwrap_or_else(|| panic!("{key}: {t}"));
    assert!(t.contains("Through the camera \"Shot\" at (0.000, 0.000, 6.000)"), "{t}");
    assert!(line("Hidden").contains("\"Behind\" (not at all visible behind \"Wall\")"), "{t}");
    assert!(line("Cut off").contains("\"Edge\" by the right"), "{t}");
    assert!(line("Too small").contains("\"Speck\""), "{t}");
    assert!(line("Outside").contains("\"Away\""), "{t}");
    // From behind, given by hand.
    let look = Look { from: [0.0, 0.0, -6.0], to: None, angle: 40.0, aspect: 1.5 };
    let t = measure(&file, &Options { camera: Some(look), ..Default::default() }).unwrap().text;
    let given = t.split("Seen from (0.000, 0.000, -6.000)").nth(1).unwrap();
    assert!(!given.contains("Hidden: \"Behind\""), "{given}");
}

#[test]
fn texture_detail_is_measured_against_real_size() {
    let dir = Dir::new("density");
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 30])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    dir.put("red.png", png.into_inner());
    let quad = |x: f32| (vec![[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x + 1.0, 1.0, 0.0], [x, 1.0, 0.0]], vec![[0, 1, 2], [0, 2, 3]]);
    let file = dir.put("a.glb", glb(&[("Near", quad(0.0)), ("Large", quad(3.0))], |all| {
        all["images"] = json!([{"uri": "red.png"}, {"uri": "../outside.png"}]);
        all["textures"] = json!([{"source": 0}]);
        all["materials"] = json!([{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}]);
        (0..2).for_each(|i| all["meshes"][i]["primitives"][0]["material"] = json!(0));
        all["nodes"][1]["scale"] = json!([4.0, 4.0, 1.0]);
    }));
    let t = text_of(&file);
    assert!(t.contains("16 pixels a metre for most of the surface") && t.contains("to 64 (\"Near\"), 4.00 times apart"), "{t}");
    assert!(t.contains("\"../outside.png\" is missing: it lies outside the folder"), "{t}");
}

#[test]
fn two_shapes_are_laid_over_each_other_before_they_are_compared() {
    let dir = Dir::new("compare");
    let l = |long: f32| vec![("Foot", block([0.0, 0.25, 0.0], [2.0, 0.5, 1.0])), ("Post", block([-0.75, 0.5 + long / 2.0, 0.0], [0.5, long, 1.0])), ("Knob", block([0.8, 0.6, 0.3], [0.2, 0.2, 0.2]))];
    let a = dir.put("a.obj", obj(&l(2.0)));
    // Turned onto another axis, in millimetres.
    let mm: Vec<_> = l(2.0).into_iter().map(|(n, (p, f))| (n, (p.into_iter().map(|p| [p[0] * 1000.0, -p[2] * 1000.0, p[1] * 1000.0]).collect(), f))).collect();
    let r = compare(&a, &dir.put("mm.obj", obj(&mm)), &Options::default()).unwrap();
    assert!(!r.same && r.likeness > 0.99, "{}", r.text);
    assert!(r.text.contains("1000 times the reference's size") && r.text.contains("90° about -x"), "{}", r.text);
    // A piece less.
    let r = compare(&a, &dir.put("less.obj", obj(&l(2.0)[..2])), &Options::default()).unwrap();
    assert!(r.text.contains("1. In the reference, not in the result: \"Knob\"") && r.picture.is_some(), "{}", r.text);
    // Another length: named as such, not hidden in a scale.
    let r = compare(&a, &dir.put("short.obj", obj(&l(1.0))), &Options::default()).unwrap();
    assert!(r.likeness < 0.95 && r.text.contains("Solid volume in common") && r.text.contains("y "), "{}", r.text);
}

#[test]
fn broken_and_hostile_files_end_in_a_sentence() {
    let dir = Dir::new("hostile");
    let part = [("Box", block([0.0; 3], [1.0; 3]))];
    let huge = |all: &mut serde_json::Value| all["accessors"][0]["count"] = json!(4_000_000_000u64);
    let past = |all: &mut serde_json::Value| all["accessors"][0]["bufferView"] = json!(99);
    let ring = |all: &mut serde_json::Value| all["nodes"][0]["children"] = json!([0]);
    let draco = |all: &mut serde_json::Value| all["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
    let good = glb(&part, |_| ());
    let mut stl = vec![0u8; 80];
    stl.extend(u32::MAX.to_le_bytes());
    let cases = [
        dir.put("huge.glb", glb(&part, huge)),
        dir.put("past.glb", glb(&part, past)),
        dir.put("draco.glb", glb(&part, draco)),
        dir.put("short.glb", &good[..good.len() - 40]),
        dir.put("count.stl", &stl),
        dir.put("a.ply", "ply\nformat binary_little_endian 1.0\nelement vertex 99999999\nproperty float x\nend_header\n"),
        dir.put("text.obj", "just some words\n"),
        dir.put("a.txt", "just some words\n"),
    ];
    for file in &cases {
        let e = measure(file, &Options::default()).expect_err(&file.display().to_string());
        assert!(e.contains(&*file.file_name().unwrap().to_string_lossy()), "{e}");
    }
    assert!(text_of(&dir.put("ring.glb", glb(&part, ring))).contains("1 part,"));
    // Points that do not exist, and names that act on a terminal.
    let t = text_of(&dir.put("odd.obj", format!("{}f 1 2 999\n", obj(&[("\u{1b}[2JBox", part[0].1.clone())]))));
    assert!(t.contains("1 faces name points that do not exist") && !t.contains('\u{1b}'), "{t}");
}


/// How much of a picture is clearly red.
fn red(png: &Option<Vec<u8>>) -> (u32, u32, f64) {
    let p = image::load_from_memory(png.as_ref().unwrap()).unwrap().to_rgb8();
    let n = p.pixels().filter(|p| p[0] as i32 > p[1] as i32 + 40 && p[0] as i32 > p[2] as i32 + 40).count();
    (p.width(), p.height(), n as f64 / (p.width() * p.height()) as f64)
}

fn painted(parts: &[(&str, Mesh)]) -> Vec<u8> {
    glb(parts, |all| {
        all["materials"] = json!([{"pbrMetallicRoughness": {"baseColorFactor": [0.5, 0.01, 0.01, 1.0], "metallicFactor": 0.0}}]);
        all["meshes"][0]["primitives"][0]["material"] = json!(0);
    })
}

#[test]
fn a_thing_of_any_shape_and_size_fills_its_sheet_in_its_own_color() {
    let dir = Dir::new("sheet");
    for (i, (size, least)) in [([1.0f32, 1.0, 1.0], 0.2), ([4.0, 1.0, 2.0], 0.2), ([0.02, 30.0, 0.02], 0.0002), ([30.0, 0.02, 0.02], 0.0002), ([5.0, 0.0, 5.0], 0.05), ([1e-4; 3], 0.2), ([1e5; 3], 0.2)].into_iter().enumerate() {
        let r = measure(&dir.put(&format!("{i}.glb"), painted(&[("Thing", block([7.0 * size[0], 0.0, 0.0], size))])), &Options::default()).unwrap();
        let (w, h, share) = red(&r.picture);
        assert!(w <= 2048 && (400..=2048).contains(&h) && share > least, "{size:?}: {w}x{h}, {share}");
        assert!(red(&r.view).2 > least, "{size:?}");
    }
}

#[test]
fn a_wide_floor_or_a_sky_does_not_make_the_rest_a_speck() {
    let dir = Dir::new("floor");
    let file = dir.put("a.glb", painted(&[("Lamp", block([0.0, 0.5, 0.0], [1.0; 3])), ("Floor", block([0.0, -0.05, 0.0], [200.0, 0.1, 200.0])), ("Sky", block([0.0; 3], [900.0; 3]))]));
    let r = measure(&file, &Options::default()).unwrap();
    assert!(r.text.contains("\"Floor\": far larger than the rest") && r.text.contains("\"Sky\": all around the rest"), "{}", r.text);
    assert!(red(&r.view).2 > 0.1);
    // One point, one large look.
    let near = measure(&file, &Options { camera: Some(Look { from: [0.0, 0.5, 3.0], to: None, angle: 40.0, aspect: 1.5 }), ..Default::default() }).unwrap();
    assert!(red(&near.picture).2 > 0.1 && !near.text.contains("Holes"), "{}", near.text);
}

#[test]
fn files_named_inside_are_opened_only_where_they_may_be() {
    let dir = Dir::new("named");
    let own = dir.0.join("own");
    std::fs::create_dir_all(own.join("tex")).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    let secret = dir.put("secret.png", &png);
    dir.put("own/tex/fine.png", &png);
    dir.put("own/denied.png", &png);
    let mut names = vec![
        ("tex/fine.png".to_string(), None),
        ("tex/../tex/fine.png".into(), None),
        (own.join("tex/fine.png").display().to_string(), None),
        ("../secret.png".into(), Some("lies outside")),
        ("%2e%2e/secret.png".into(), Some("lies outside")),
        ("tex/../../secret.png".into(), Some("lies outside")),
        ("../nothing.png".into(), Some("lies outside")),
        (secret.display().to_string(), Some("lies outside")),
        ("denied.png".into(), Some("not allowed")),
        ("tex/../denied.png".into(), Some("not allowed")),
        ("gone.png".into(), Some("not there")),
        ("https://example.com/a.png".into(), Some("an address")),
        ("//host/share/a.png".into(), Some("an address")),
        ("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC".into(), None),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, own.join("link.png")).unwrap();
        std::os::unix::fs::symlink(&dir.0, own.join("up")).unwrap();
        std::os::unix::fs::symlink(own.join("denied.png"), own.join("other.png")).unwrap();
        names.extend([("link.png".into(), Some("lies outside")), ("up/secret.png".into(), Some("lies outside")), ("other.png".into(), Some("not allowed"))]);
    }
    // Links to folders that everybody may make.
    #[cfg(windows)]
    {
        std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([own.join("up"), dir.0.clone()]).output().unwrap();
        names.extend([("up/secret.png".into(), Some("lies outside")), (r"\\host\share\a.png".into(), Some("an address"))]);
    }
    let options = Options { may_open: Some(std::sync::Arc::new(|p: &Path| !p.ends_with("denied.png"))), ..Options::default() };
    let part = [("Box", block([0.0; 3], [1.0; 3]))];
    let told = |file: &Path, options: &Options| load::load(file, options).map_or_else(|e| e, |s| s.notes.join(" "));
    for (name, refused) in &names {
        // The same name as a picture, as shapes, as materials, and as their picture.
        let picture = dir.put("own/picture.glb", glb(&part, |all| all["images"] = json!([{"uri": name}])));
        let shapes = dir.put("own/shapes.gltf", json!({"asset": {"version": "2.0"}, "buffers": [{"uri": name, "byteLength": 1}]}).to_string());
        let materials = dir.put("own/materials.obj", format!("mtllib {name}\n{}", obj(&part)));
        dir.put("own/m.mtl", format!("newmtl a\nmap_Kd {name}\n"));
        let texture = dir.put("own/texture.obj", format!("mtllib m.mtl\nusemtl a\n{}", obj(&part)));
        let of_obj = !name.starts_with("data:");
        for file in [Some(picture), Some(shapes), of_obj.then_some(materials), of_obj.then_some(texture)].into_iter().flatten() {
            let t = told(&file, &options);
            match refused {
                Some(why) => assert!(t.contains(why), "{name} in {}: {t}", file.display()),
                None => assert!(["outside", "not allowed", "not there", "an address"].iter().all(|w| !t.contains(w)), "{name} in {}: {t}", file.display()),
            }
        }
    }
    // The working folder holds files for several models.
    let shared = dir.put("own/shared.glb", glb(&part, |all| all["images"] = json!([{"uri": "../secret.png"}])));
    let shared = measure(&shared, &Options { within: Some(dir.0.clone()), ..options }).unwrap().text;
    assert!(shared.contains("1 picture (../secret.png 8×8)"), "{shared}");
}
