//! Reads a 3D file into parts in one world. Files come from anywhere: every
//! count is checked against what the file really holds before room is made
//! for it, and nothing outside the file's own folder is opened.

mod gltf;
mod obj;
mod ply;
mod stl;

use crate::geo::{wide, Bounds, Tri, P};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_BYTES: u64 = 256 << 20;
pub(crate) const MAX_TRIANGLES: usize = 3_000_000;
pub(crate) const MAX_POINTS: usize = 9_000_000;
pub(crate) const MAX_PARTS: usize = 20_000;
const MAX_TEXTURES: usize = 512;
/// Pictures a file uses are opened up to this many pixels in all; past it
/// their size is still read, only not their colors.
const MAX_PIXELS: u64 = 128 << 20;

/// How long one call may work; what is left undone then is said.
#[derive(Clone, Copy)]
pub(crate) struct Clock(Instant);

impl Clock {
    pub fn new(seconds: f64) -> Clock {
        Clock(Instant::now() + Duration::from_secs_f64(seconds.clamp(0.1, 600.0)))
    }
    pub fn over(&self) -> bool {
        Instant::now() > self.0
    }
}

#[derive(Default)]
pub(crate) struct Part {
    pub name: String,
    pub points: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub colors: Vec<[u8; 3]>,
    pub tris: Vec<[u32; 3]>,
    /// The material of each triangle; one for all when it holds one.
    pub materials: Vec<u16>,
    /// Which shape in the file this is a copy of.
    pub shape: usize,
}

impl Part {
    pub fn tri(&self, i: usize) -> Tri {
        let t = self.tris[i];
        [0, 1, 2].map(|k| wide(self.points[t[k] as usize]))
    }
    pub fn material(&self, i: usize) -> usize {
        *self.materials.get(i).or(self.materials.first()).unwrap_or(&0) as usize
    }
    pub fn bounds(&self) -> Bounds {
        if self.tris.is_empty() {
            return Bounds::of(self.points.iter().map(|p| wide(*p)));
        }
        Bounds::of(self.tris.iter().flatten().map(|i| wide(self.points[*i as usize])))
    }
}

#[derive(Clone)]
pub(crate) struct Material {
    pub name: String,
    /// As shown on a screen.
    pub color: [u8; 3],
    pub alpha: f32,
    /// 0 to 1 each: how much it is metal, how dull it is.
    pub metal: f32,
    pub rough: f32,
    pub cutout: bool,
    pub double_sided: bool,
    /// Its picture, and how often it is laid over 0 to 1.
    pub texture: Option<usize>,
    pub shows_color: bool,
    pub tile: [f32; 2],
}

impl Default for Material {
    fn default() -> Self {
        Material { name: String::new(), color: [190, 190, 190], alpha: 1.0, metal: 0.0, rough: 0.55, cutout: false, double_sided: false, texture: None, shows_color: true, tile: [1.0, 1.0] }
    }
}

pub(crate) struct Texture {
    pub name: String,
    pub size: (u32, u32),
    pub small: Option<image::RgbaImage>,
}

#[derive(Clone, Debug)]
pub(crate) struct Camera {
    pub name: String,
    pub at: P,
    pub right: P,
    pub up: P,
    /// Away from what it looks at.
    pub back: P,
    /// Half the height of the frame: at distance 1, or everywhere when flat.
    pub half: f64,
    pub flat: bool,
    /// Width by height, when the camera says so.
    pub aspect: Option<f64>,
}

#[derive(Default)]
pub(crate) struct Scene {
    pub format: &'static str,
    pub parts: Vec<Part>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    pub cameras: Vec<Camera>,
    /// The file says its numbers are metres.
    pub metres: bool,
    /// Which axis is up: 1 is y, 2 is z.
    pub up: usize,
    pub animations: usize,
    pub notes: Vec<String>,
}

impl Scene {
    pub fn triangles(&self) -> usize {
        self.parts.iter().map(|p| p.tris.len()).sum()
    }
    pub fn bounds(&self) -> Bounds {
        let mut b = Bounds::EMPTY;
        self.parts.iter().for_each(|p| b.join(&p.bounds()));
        b
    }
}

/// A name from a file: one line, short, nothing that acts on a terminal.
pub(crate) fn clean(name: &str) -> String {
    let line: String = name.chars().map(|c| if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }).take(120).collect();
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read_file(path: &Path, most: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let gone = |e: std::io::Error| format!("it cannot be opened ({e})");
    let meta = std::fs::metadata(path).map_err(gone)?;
    if !meta.is_file() {
        return Err("it is not a file".into());
    }
    let mut out = Vec::new();
    if meta.len() <= most {
        std::fs::File::open(path).map_err(gone)?.take(most + 1).read_to_end(&mut out).map_err(gone)?;
    }
    if meta.len() > most || out.len() as u64 > most {
        return Err(format!("it is too large ({} MB; up to {} MB is read, with all files it names)", meta.len() >> 20, MAX_BYTES >> 20));
    }
    Ok(out)
}

/// The files a 3D file names. Whoever made it chose the names, so none
/// leads out of its own folder and the working folder, by "..", from the
/// root or through a link, and the caller has the last word on each.
pub(crate) struct Beside {
    folder: PathBuf,
    /// Where a named file may lie, links resolved; its own folder first.
    roots: Vec<PathBuf>,
    may_open: Option<crate::MayOpen>,
    /// What may still be read.
    left: std::cell::Cell<u64>,
}

impl Beside {
    fn new(file: &Path, options: &crate::Options, spent: usize) -> Beside {
        let folder = file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let real = |p: &Path| meccha_sys::path::canonicalize(p).ok();
        let roots: Vec<PathBuf> = real(folder).into_iter().chain(options.within.as_deref().and_then(real)).collect();
        Beside { folder: roots.first().cloned().unwrap_or(folder.to_path_buf()), roots, may_open: options.may_open.clone(), left: (MAX_BYTES.saturating_sub(spent as u64)).into() }
    }

    /// The file's bytes, or why it was not opened.
    pub fn open(&self, name: &str) -> Result<Vec<u8>, String> {
        let name = percent(name).replace('\\', "/");
        if name.contains("://") || name.starts_with("//") {
            return Err("it is an address elsewhere, and only files beside this one are opened".into());
        }
        let mut named = PathBuf::new();
        for part in self.folder.join(&name).components() {
            match part {
                Component::ParentDir => { named.pop(); }
                Component::CurDir => {}
                other => named.push(other),
            }
        }
        let real = meccha_sys::path::canonicalize(self.folder.join(&name));
        let at = real.as_deref().unwrap_or(&named);
        if !self.roots.iter().any(|r| at.starts_with(r)) {
            return Err("it lies outside the folder of this file".into());
        }
        if self.may_open.as_ref().is_some_and(|may| !may(&named) || !may(at)) {
            return Err("reading it is not allowed here".into());
        }
        let real = real.map_err(|_| "it is not there")?;
        let bytes = read_file(&real, self.left.get())?;
        self.left.set(self.left.get() - bytes.len() as u64);
        Ok(bytes)
    }
}

fn percent(text: &str) -> String {
    let b = text.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let coded = (b[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(coded.unwrap_or(b[i]));
        i += if coded.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The size of a picture, and a small copy while there is room for it.
pub(crate) fn texture(name: &str, bytes: &[u8], spent: &mut u64) -> Option<Texture> {
    let name = clean(name);
    // KTX2 keeps its size at a fixed place; its colors stay packed.
    if bytes.starts_with(b"\xabKTX 20\xbb") {
        let n = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        return Some(Texture { name, size: (n(20)?, n(24)?), small: None });
    }
    let reader = || image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok();
    let size = reader()?.into_dimensions().ok()?;
    let pixels = size.0 as u64 * size.1 as u64;
    let small = (*spent + pixels <= MAX_PIXELS).then(|| {
        *spent += pixels;
        let mut open = reader()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(MAX_PIXELS * 4);
        open.limits(limits);
        let picture = open.decode().ok()?;
        Some(if size.0.max(size.1) > 1024 { picture.thumbnail(1024, 1024) } else { picture }.to_rgba8())
    });
    Some(Texture { name, size, small: small.flatten() })
}

/// A face with many corners as triangles, also when it is not convex.
pub(crate) fn fill(corners: &[P], out: &mut Vec<[usize; 3]>) {
    use crate::geo::{cross, dot, len, sub};
    let n = corners.len();
    if n < 3 {
        return;
    }
    let mut look = [0.0; 3];
    for i in 1..n - 1 {
        look = crate::geo::add(look, cross(sub(corners[i], corners[0]), sub(corners[i + 1], corners[0])));
    }
    let turn = |a: usize, b: usize, c: usize| dot(cross(sub(corners[b], corners[a]), sub(corners[c], corners[a])), look);
    let convex = (0..n).all(|i| turn(i, (i + 1) % n, (i + 2) % n) >= 0.0);
    if n == 3 || convex || n > 512 || len(look) == 0.0 {
        out.extend((1..n - 1).map(|i| [0, i, i + 1]));
        return;
    }
    let mut left: Vec<usize> = (0..n).collect();
    while left.len() > 3 {
        let m = left.len();
        let ear = (0..m).find(|i| {
            let (a, b, c) = (left[(i + m - 1) % m], left[*i], left[(i + 1) % m]);
            turn(a, b, c) > 0.0 && !left.iter().any(|p| ![a, b, c].contains(p) && turn(a, b, *p) >= 0.0 && turn(b, c, *p) >= 0.0 && turn(c, a, *p) >= 0.0)
        });
        let i = ear.unwrap_or(0);
        out.push([left[(i + m - 1) % m], left[i], left[(i + 1) % m]]);
        left.remove(i);
    }
    out.push([left[0], left[1], left[2]]);
}

pub(crate) fn load(path: &Path, options: &crate::Options) -> Result<Scene, String> {
    let bytes = read_file(path, MAX_BYTES).map_err(|e| format!("{}: {e}", path.display()))?;
    let beside = Beside::new(path, options, bytes.len());
    let end = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let head = &bytes[..bytes.len().min(4096)];
    let mut scene = if bytes.starts_with(b"glTF") {
        gltf::binary(&bytes, &beside)
    } else if bytes.starts_with(b"ply") {
        ply::read(&bytes)
    } else if end == "gltf" || (head.trim_ascii_start().starts_with(b"{") && end != "obj" && end != "stl") {
        gltf::text(&bytes, &beside)
    } else if end == "stl" || (end != "obj" && bytes.starts_with(b"solid")) {
        stl::read(&bytes)
    } else if end == "obj" {
        obj::read(&bytes, &beside)
    } else {
        Err("not a 3D file read here. glTF, GLB, OBJ, STL and PLY are; most programs export one of them.".to_string())
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut odd = 0usize;
    for part in &mut scene.parts {
        part.name = clean(&part.name);
        let Part { points, tris, materials, .. } = part;
        let fine = |t: &[u32; 3]| t.iter().all(|i| points.get(*i as usize).is_some_and(|p| p.iter().all(|v| v.is_finite() && v.abs() < 1e18)));
        if !tris.iter().all(fine) {
            odd += tris.iter().filter(|t| !fine(t)).count();
            let kept: Vec<usize> = (0..tris.len()).filter(|i| fine(&tris[*i])).collect();
            if materials.len() > 1 {
                *materials = kept.iter().map(|i| materials[*i]).collect();
            }
            *tris = kept.iter().map(|i| tris[*i]).collect();
        }
    }
    if odd > 0 {
        scene.notes.push(format!("{odd} faces name points that do not exist or are not numbers; left out."));
    }
    if scene.materials.is_empty() {
        scene.materials.push(Material::default());
    }
    Ok(scene)
}
