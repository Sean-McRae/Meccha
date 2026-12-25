//! 3D files, looked at: Read draws one from every side and measures it,
//! Compare holds two against each other (the work is in `crates/things`).

use super::{ToolContext, ToolOutcome};
use meccha_things::{Look, Options, Report};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub use meccha_things::reads;

/// How a 3D file is opened here: the files it names were chosen by whoever
/// made it, so each is held to the rules for a Read of it.
fn guarded(ctx: &ToolContext) -> Options {
    let permissions = ctx.permissions.clone();
    let (cwd, real) = (ctx.cwd.clone(), ctx.cwd.canonicalize().unwrap_or_else(|_| ctx.cwd.clone()));
    let may_open = move |path: &Path| {
        // Rules are written from the working folder, which may itself be reached through a link.
        let inside = path.strip_prefix(&real).ok().filter(|_| real != cwd);
        let allowed = |file: &Path| matches!(permissions.check("Read", &serde_json::json!({"file_path": file})), crate::permissions::Decision::Allow);
        !super::fs_tools::blocked_secret_file(path) && allowed(path) && inside.is_none_or(|rest| allowed(rest) && allowed(&cwd.join(rest)))
    };
    Options { within: Some(ctx.cwd.clone()), may_open: Some(std::sync::Arc::new(may_open)), ..Options::default() }
}

/// Read's own parameters for such a file.
fn options(ctx: &ToolContext, input: &Value) -> Result<Options, String> {
    // As text or as a list, whichever a model sends.
    let from = match &input["from"] {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        v => v.to_string(),
    };
    let numbers: Vec<f64> = from.split(|c: char| c.is_whitespace() || ",;[]()".contains(c)).filter(|w| !w.is_empty()).map_while(|w| w.parse().ok()).filter(|n: &f64| n.is_finite()).collect();
    let camera = match numbers[..] {
        _ if from.trim().is_empty() => None,
        [x, y, z] => Some(Look { from: [x, y, z], to: None, angle: 40.0, aspect: 1.5 }),
        [x, y, z, a, b, c] => Some(Look { from: [x, y, z], to: Some([a, b, c]), angle: 40.0, aspect: 1.5 }),
        _ => return Err("from is where to look from, \"x, y, z\" in the file's own numbers, or that and the point to look at, \"x, y, z, x, y, z\".".into()),
    };
    let part = input["part"].as_str().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
    Ok(Options { camera, part, seconds: 12.0, ..guarded(ctx) })
}

async fn work(job: impl FnOnce() -> Result<Report, String> + Send + 'static) -> Result<Report, ToolOutcome> {
    match tokio::task::spawn_blocking(job).await {
        Ok(done) => done.map_err(ToolOutcome::err),
        Err(e) => Err(ToolOutcome::err(format!("The 3D file could not be measured: {e}"))),
    }
}

/// Where the drawing of a file is kept, one for each file.
fn kept(ctx: &ToolContext, file: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    file.hash(&mut h);
    let dir = crate::permissions::scratch_dir().map(PathBuf::from).unwrap_or_else(|| ctx.session_dir.clone()).join("sheets");
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    dir.join(format!("{stem}-{:08x}.png", h.finish() as u32))
}

/// The one view of the thing that belongs to its sheet.
pub fn view_beside(sheet: &Path) -> PathBuf {
    sheet.with_extension("view.png")
}

/// Keeps both pictures, as old as the file they show: whoever asks when a
/// picture was made asks about the thing in it.
fn keep(sheet: &Path, picture: &[u8], view: &[u8], file: &Path) -> std::io::Result<()> {
    let made = std::fs::metadata(file)?.modified()?;
    std::fs::create_dir_all(sheet.parent().unwrap_or(Path::new(".")))?;
    for (to, bytes) in [(sheet.to_path_buf(), picture), (view_beside(sheet), view)] {
        std::fs::write(&to, bytes)?;
        std::fs::File::options().write(true).open(&to)?.set_modified(made)?;
    }
    Ok(())
}

/// Read of a 3D file: what is in it as measured facts, and the drawing.
pub async fn open(ctx: &ToolContext, file: &Path, input: &Value) -> ToolOutcome {
    let options = match options(ctx, input) {
        Ok(o) => o,
        Err(e) => return ToolOutcome::err(e),
    };
    let whole = options.camera.is_none() && options.part.is_none();
    let from = file.to_path_buf();
    let report = match work(move || meccha_things::measure(&from, &options)).await {
        Ok(r) => r,
        Err(e) => return e,
    };
    ctx.state.read_files.lock().unwrap().insert(file.to_path_buf());
    let mut source = super::fs_tools::rel_display(&ctx.cwd, file);
    if let (true, Some(picture), Some(view)) = (whole, &report.picture, &report.view) {
        let sheet = kept(ctx, file);
        if keep(&sheet, picture, view, file).is_ok() {
            source = sheet.display().to_string();
        }
    }
    let mut output = report.text;
    if whole {
        output.push_str(" Read with part=\"name\" or from=\"x, y, z\" looks closer.");
    }
    ToolOutcome { output, is_error: false, image: report.picture.and_then(|p| super::paint::attach(p, source)) }
}

/// Compare with two 3D files.
pub async fn compare(ctx: &ToolContext, reference: &Path, result: &Path) -> ToolOutcome {
    let (a, b, options) = (reference.to_path_buf(), result.to_path_buf(), guarded(ctx));
    let report = match work(move || meccha_things::compare(&a, &b, &options)).await {
        Ok(r) => r,
        Err(e) => return e,
    };
    ctx.state.read_files.lock().unwrap().extend([reference.to_path_buf(), result.to_path_buf()]);
    let about = |p: &Path| super::fs_tools::rel_display(&ctx.cwd, p);
    if report.same {
        ctx.state.memory.note_outcome(&format!("Compare {} with {}", about(result), about(reference)), true, "");
    }
    let image = report.picture.and_then(|p| super::paint::attach(p, about(result)));
    let shown = if image.is_some() && !report.same { "\nAttached: the reference above, the result below, in red where they differ." } else { "" };
    ToolOutcome { output: report.text + shown, is_error: false, image }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A box, `high` tall, as a glTF binary with one red material.
    fn glb(high: f32) -> Vec<u8> {
        let points: Vec<[f32; 3]> = (0..8).map(|i| [(i & 1) as f32, (i >> 1 & 1) as f32 * high, (i >> 2) as f32]).collect();
        let faces: [u16; 36] = [0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5];
        let mut bin: Vec<u8> = points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        bin.extend(faces.iter().flat_map(|v| v.to_le_bytes()));
        let mut text = json!({
            "asset": {"version": "2.0"}, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": "Crate"}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
            "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [0.6, 0.02, 0.02, 1.0], "metallicFactor": 0.0}}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3"}, {"bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR"}],
            "bufferViews": [{"buffer": 0, "byteLength": 96}, {"buffer": 0, "byteOffset": 96, "byteLength": 72}],
            "buffers": [{"byteLength": bin.len()}]
        }).to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend(((28 + text.len() + bin.len()) as u32).to_le_bytes());
        for (kind, body) in [(b"JSON", &text), (b"BIN\0", &bin)] {
            out.extend((body.len() as u32).to_le_bytes());
            out.extend(kind);
            out.extend(body);
        }
        out
    }

    #[tokio::test]
    async fn reading_a_3d_file_measures_and_shows_it_and_the_judge_sees_it_too() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        // File times are coarser than the clock.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.path().join("crate.glb"), glb(2.0)).unwrap();
        let call = json!({"file_path": dir.path().join("crate.glb")});
        let read = crate::tools::execute_tool(&ctx, "Read", &call).await;
        assert!(!read.is_error && read.output.contains("y 2 m (up)") && read.output.contains("12 triangles"), "{}", read.output);
        let Some(crate::provider::Block::Image { source, width, height, .. }) = &read.image else { panic!("no picture") };
        assert!(*width > 1000 && width.max(height) <= &super::super::fs_tools::MAX_IMAGE_SIDE);
        let view = view_beside(Path::new(source));
        assert!(Path::new(source).is_file() && view.is_file());

        // Made since the request: the judge looks at it. Older: it does not.
        let now = std::time::SystemTime::now();
        let look = |since: std::time::SystemTime, before: Option<PathBuf>| {
            let mut held = crate::judge::Held::new("crates", vec![], false);
            (held.since, held.view) = (since, before);
            *ctx.state.held.lock().unwrap() = Some(held);
            let (ctx, call, mut read) = (ctx.clone(), call.clone(), read.clone());
            async move {
                assert!(crate::look::after(&ctx, "Read", &call, &mut read).await.is_none());
                ctx.state.held.lock().unwrap().take().unwrap().view
            }
        };
        let earlier = now - std::time::Duration::from_secs(600);
        assert_eq!(look(earlier, None).await, Some(view.clone()));
        assert_eq!(look(now + std::time::Duration::from_secs(600), None).await, None);
        // A picture its maker took of this version says more than ours.
        let shot = dir.path().join("render.png");
        std::fs::write(&shot, "x").unwrap();
        assert_eq!(look(earlier, Some(shot.clone())).await, Some(shot.clone()));
        std::fs::File::options().write(true).open(&shot).unwrap().set_modified(earlier).unwrap();
        assert_eq!(look(earlier, Some(shot)).await, Some(view));

        // Closer: one part, one point; a name that is not there says what is.
        let near = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "crate.glb", "part": "crate", "from": "3, 2, 4"})).await;
        assert!(near.output.contains("Seen from (3.000, 2.000, 4.000)") && near.image.is_some(), "{}", near.output);
        let listed = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "crate.glb", "from": [3, 2, 4, 0, 1, 0]})).await;
        assert!(listed.output.contains("looking at (0.000, 1.000, 0.000)"), "{}", listed.output);
        assert!(crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "crate.glb", "from": "the left"})).await.is_error);
        let gone = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "crate.glb", "part": "wheel"})).await;
        assert!(gone.is_error && gone.output.contains("Crate"), "{}", gone.output);
    }

    #[tokio::test]
    async fn a_broken_3d_file_ends_in_a_sentence_and_two_whole_ones_are_compared() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let whole = glb(1.0);
        std::fs::write(dir.path().join("a.glb"), &whole).unwrap();
        std::fs::write(dir.path().join("b.glb"), glb(1.5)).unwrap();
        std::fs::write(dir.path().join("cut.glb"), &whole[..whole.len() - 30]).unwrap();
        let cut = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "cut.glb"})).await;
        assert!(cut.is_error && cut.output.contains("cut short") && cut.image.is_none(), "{}", cut.output);
        let off = crate::tools::execute_tool(&ctx, "Compare", &json!({"reference": "a.glb", "result": "b.glb"})).await;
        assert!(!off.is_error && off.output.contains("y 1.5 m instead of 1 m") && off.image.is_some(), "{}", off.output);
        let same = crate::tools::execute_tool(&ctx, "Compare", &json!({"reference": "a.glb", "result": "a.glb"})).await;
        assert!(same.output.contains("Same shape in the same place") && !same.output.contains("in red"), "{}", same.output);
        // The text of one that is text stays within reach.
        std::fs::write(dir.path().join("t.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let text = crate::tools::execute_tool(&ctx, "Read", &json!({"file_path": "t.obj", "offset": 4})).await;
        assert!(text.output.contains("f 1 2 3") && text.image.is_none(), "{}", text.output);
    }

    #[tokio::test]
    async fn files_a_3d_file_names_are_held_to_the_rules_for_reading_them() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap().join("work");
        std::fs::create_dir_all(cwd.join("private")).unwrap();
        // The working folder may itself be reached through a link.
        #[cfg(unix)]
        let cwd = {
            std::os::unix::fs::symlink(&cwd, dir.path().join("linked")).unwrap();
            dir.path().join("linked")
        };
        let mut ctx = crate::tools::tests::test_context(&cwd);
        let rules = crate::context::PermissionsSettings { deny: vec!["Read(private/**)".into()], ask: vec!["Read(asked.mtl)".into()], ..Default::default() };
        ctx.permissions = std::sync::Arc::new(crate::permissions::PermissionEngine::new(cwd.clone(), vec![], crate::config::PermissionMode::Default, false, &rules, &[], &[]));
        for at in ["fine.mtl", "asked.mtl", ".env", "private/a.mtl", "../secret.mtl"] {
            std::fs::write(cwd.canonicalize().unwrap().join(at), "newmtl hidden\nKd 1 0 0\n").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(cwd.join("private/a.mtl"), cwd.join("link.mtl")).unwrap();
        let outside = dir.path().join("secret.mtl").canonicalize().unwrap().display().to_string();
        let mut cases = vec![("fine.mtl", None), ("private/a.mtl", Some("not allowed")), ("./x/../private/a.mtl", Some("not allowed")), ("asked.mtl", Some("not allowed")), (".env", Some("not allowed")), ("../secret.mtl", Some("lies outside")), (&outside, Some("lies outside"))];
        if cfg!(unix) {
            cases.push(("link.mtl", Some("not allowed")));
        }
        for (name, refused) in cases {
            std::fs::write(cwd.join("a.obj"), format!("mtllib {name}\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n")).unwrap();
            let calls = [("Read", json!({"file_path": "a.obj"})), ("Compare", json!({"reference": "a.obj", "result": "a.obj"}))];
            // Drawing is slow in a debug build: Compare only where a rule denies.
            for call in calls.iter().take(if name == "private/a.mtl" { 2 } else { 1 }) {
                let out = crate::tools::execute_tool(&ctx, call.0, &call.1).await;
                assert!(!out.is_error, "{}", out.output);
                assert_eq!(out.output.contains("material file"), refused.is_some(), "{name}: {}", out.output);
                assert!(refused.is_none_or(|why| out.output.contains(why)), "{name}: {}", out.output);
            }
        }
    }
}
