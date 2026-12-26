//! Paint: a picture from a described scene, and a scene from a real picture
//! (the work is in `crates/paint`).
//!
//! A model that can only place flat shapes knows more than its hands can
//! show. Here a shape is a surface with light, folds and a real material,
//! and any real picture opens as a scene to learn from and start with.

use super::{ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::permissions::Decision;
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Paint",
        "Paints a picture at its exact final size from a scene of forms: a sprite, icon, texture or illustration. What you make is new: decide what it is and draw its forms yourself; real pictures show how such a thing is built, lit and finished. Go on one part at a time with change, so that it is whole at every step: {\"hair\": [new forms]} puts them where that part's layers were, {\"hair\": []} takes it out, a new name adds a part on top; everything else stays.\nScene: {\"size\":[w,h], \"pictures\":{\"a\":\"real.png\"} (short names, optional), \"colors\":64 (at most, optional), \"materials\":{\"cloth\":[\"#dark\",…,\"#light\"] or \"#color\" or {\"from\":\"real.png\",\"region\":[x,y,w,h]}}, \"forms\":[back to front]}. All positions are final pixels.\nForm: {\"name\", one of \"shape\":[[x,y],…] (smooth; \"sharp\":true for corners) | \"ellipse\":[cx,cy,rx,ry] | \"line\":[[x,y],…] with \"width\":[from,to]}, and how it is painted:\n- \"as\":{\"picture\":\"real.png\",\"at\":[x,y]}: the way the real piece at that point is painted (its strokes, folds, edges, light; several points for several pieces), in your \"material\" or, without one, in its own colors. This gives a new shape the finish of the real thing; prefer it whenever there are real examples. Take each piece from what is most like it, from different pictures.\n- or \"material\" with your own shading, all optional: \"tone\" 0–1 (0.5), \"round\" 0–1 (0.6; low for flat cloth), \"edge\" (0.3), \"shadow\" on what lies below (0.35), \"folds\":[{\"line\":[[x,y],…],\"width\":1,\"dark\":0.2}], \"lights\":[{\"at\":[x,y],\"size\":[rx,ry],\"light\":0.3}], \"strands\":{\"from\":[x,y],\"width\":1,\"strength\":0.12}.\nSmall exact things (an eye, a buckle): {\"name\",\"material\",\"at\":[x,y],\"pixels\":[\"..356\",\".2578\"]}, digits into the material's colors, 0 the darkest, . empty; or \"key\":{\"a\":\"#…\"} instead of a material. Part of a picture as it is: {\"picture\":\"a.png\",\"region\":[x,y,w,h],\"at\":[x,y]}.\nThe scene as painted is kept beside the picture (name.png, name.scene.json); the next change goes on from there. Look at the result, change what is off.",
        json!({
            "type": "object",
            "properties": {
                "to": {"type": "string", "description": "The file to make: a .png, or with trace the scene's .json."},
                "scene": {"type": ["string", "object"], "description": "The scene's .json file (best: Edit it and paint again), or the scene itself."},
                "change": {"type": "object", "description": "Parts to replace, by the name before the colon in a form's name: {\"part\": [forms, back to front]}. scene is only needed the first time."},
                "like": {"type": ["string", "array"], "items": {"type": "string"}, "description": "Real examples it should belong with: shown beside it and measured against."},
                "trace": {"type": "string", "description": "Instead of scene: a real picture to open as a scene, to study how it is made or to change a picture of the user's own. Never the start of something new."},
                "region": {"type": "array", "items": {"type": "integer", "minimum": 0}, "minItems": 4, "maxItems": 4, "description": "With trace: only this part, [x, y, width, height]."}
            },
            "required": ["to"]
        }),
    )
}

/// The scene, whether it came as an object, as text, or in a file.
enum Scene {
    Given(Value),
    File(String),
    None,
}

fn scene(input: &Value) -> Scene {
    match &input["scene"] {
        Value::Object(_) => Scene::Given(input["scene"].clone()),
        Value::String(s) if s.trim_start().starts_with('{') => serde_json::from_str(s).map_or(Scene::None, Scene::Given),
        Value::String(s) if !s.trim().is_empty() => Scene::File(s.trim().to_string()),
        _ => Scene::None,
    }
}

const BUILT: &str = "Each part has its place, a point inside it, its material and its pixels: digits into the material's colors, 0 the darkest, . for nothing.";

const NAME: &str = "On the left a picture, on the right the same one with the layers it was taken apart into, each outlined and numbered. Say for every number which part of the thing it is, in one to three English words, as somebody who makes such things would call it. Layers that make up one part get exactly the same name; left and right are the viewer's. Reply with only JSON: {\"1\": \"name\", \"2\": \"name\"}";

/// Say what each layer of an opened picture is: outlines alone do not tell
/// hair from a hat, and finding out one by one costs more than drawing anew.
/// Returns the parts with the numbers of their layers, or nothing where the
/// model cannot see or does not answer.
async fn name_parts(ctx: &ToolContext, model: &str, real: &Path, scene: &mut Value) -> Option<String> {
    let parts = numbered_parts(ctx, model, real, scene).await?;
    Some(parts.iter().map(|(p, of)| format!("{p} {}", of.iter().map(usize::to_string).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join("; "))
}

async fn numbered_parts(ctx: &ToolContext, model: &str, real: &Path, scene: &mut Value) -> Option<Vec<(String, Vec<usize>)>> {
    let (whole, from) = (scene.clone(), real.to_path_buf());
    let picture = tokio::task::spawn_blocking(move || {
        let plan = meccha_paint::paint(&whole, Path::new(".")).ok()?.plan?;
        under(meccha_compare::row(&[std::fs::read(from).ok()?]).as_deref(), plan)
    }).await.ok()??;
    let forms = scene["forms"].as_array_mut()?;
    let place = |f: &Value| { let n = f["name"].as_str().unwrap_or(""); n.split_once(": ").map_or(n, |(_, a)| a).to_string() };
    let list: String = forms.iter().enumerate().map(|(i, f)| format!("{}. {}\n", i + 1, place(f))).collect();
    let content = vec![crate::provider::Block::Text { text: format!("The layers, back to front:\n{list}") }, attach(picture, "the layers".into())?];
    let request = crate::provider::ChatRequest::new(model, NAME, vec![crate::provider::Message::user_blocks(content)], Vec::new(), 4_000);
    let reply = tokio::time::timeout(std::time::Duration::from_secs(40), ctx.runtime.provider.complete(&request)).await.ok()?.ok()?;
    let names = part_names(&reply.text(), forms.len());
    // Half an answer says less than the places the layers already have.
    if names.len() * 4 < forms.len() * 3 {
        return None;
    }
    let mut parts: Vec<(String, Vec<usize>)> = Vec::new();
    for (n, name) in names {
        forms[n - 1]["name"] = json!(format!("{name}: {}", place(&forms[n - 1])));
        match parts.iter_mut().find(|(p, _)| *p == name) {
            Some((_, of)) => of.push(n),
            None => parts.push((name, vec![n])),
        }
    }
    Some(parts)
}

/// The name of each numbered layer, from whatever a model wrapped it in.
fn part_names(reply: &str, layers: usize) -> std::collections::BTreeMap<usize, String> {
    let after = reply.rsplit_once("</think>").map_or(reply, |(_, r)| r);
    let value: Value = after.find('{').zip(after.rfind('}')).filter(|(s, e)| s < e).and_then(|(s, e)| serde_json::from_str(&after[s..=e]).ok()).unwrap_or_default();
    value.as_object().into_iter().flatten().filter_map(|(k, v)| {
        let n = k.trim().parse().ok().filter(|n| (1..=layers).contains(n))?;
        let name: String = v.as_str()?.split_whitespace().collect::<Vec<_>>().join(" ").replace(':', "").chars().take(40).collect();
        (!name.is_empty()).then_some((n, name))
    }).collect()
}

/// Every picture a scene names.
fn pictures(scene: &Value) -> Vec<String> {
    // Short names stand for the files they are given.
    let short: Vec<(String, String)> = scene["pictures"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
    let mut all: Vec<String> = short.iter().map(|(_, file)| file.clone()).collect();
    all.extend(named(scene).into_iter().filter(|n| !short.iter().any(|(k, _)| k == n)));
    all
}

fn named(scene: &Value) -> Vec<String> {
    match scene {
        Value::Object(o) => o.iter().flat_map(|(k, v)| match v {
            // A light's or strands' "from" is a point, never text.
            Value::String(s) if k == "from" || k == "picture" => vec![s.clone()],
            v => named(v),
        }).collect(),
        Value::Array(a) => a.iter().flat_map(named).collect(),
        _ => Vec::new(),
    }
}

pub fn access(input: &Value) -> super::registry::Access {
    let mut from = super::compare::paths_in(&input["like"]);
    from.extend(input["trace"].as_str().filter(|p| !p.trim().is_empty()).map(str::to_string));
    match scene(input) {
        Scene::Given(s) => from.extend(pictures(&s)),
        Scene::File(f) => from.push(f),
        Scene::None => {}
    }
    super::registry::Access::Makes { file: input["to"].as_str().unwrap_or("").to_string(), from }
}

pub(crate) fn attach(png: Vec<u8>, source: String) -> Option<crate::provider::Block> {
    let side = |at: usize| Some(u32::from_be_bytes(png.get(at..at + 4)?.try_into().ok()?));
    let (width, height) = (side(16)?, side(20)?);
    Some(super::picture::block(&png, "image/png", source, width, height))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let Some(to) = input["to"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| resolve_user_path(t, &ctx.cwd)) else {
            return ToolOutcome::err("to is missing: the file to make.");
        };
        let shown = |p: &Path| super::fs_tools::rel_display(&ctx.cwd, p);
        if let Some(real) = input["trace"].as_str().filter(|t| !t.trim().is_empty()) {
            let to = if to.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) { to } else { to.with_extension("json") };
            let (path, region) = (resolve_user_path(real, &ctx.cwd), input.get("region").cloned());
            let from = path.clone();
            let done = tokio::task::spawn_blocking(move || -> Result<_, String> {
                // A small one opens as layers to reshape; its file stays named
                // in full, so the scene works from any folder.
                let whole = meccha_sys::path::canonicalize(&from).unwrap_or(from.clone());
                let layered = if region.is_none() { meccha_paint::layers(&whole, "a")? } else { None };
                let scene = match layered {
                    Some(scene) => scene,
                    None => meccha_paint::trace(&from, region.as_ref())?,
                };
                let mut png = std::io::Cursor::new(Vec::new());
                meccha_paint::paint(&scene, Path::new("."))?.image.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
                Ok((scene, meccha_compare::row(&[std::fs::read(&from).unwrap_or_default(), png.into_inner()])))
            });
            let (mut scene, picture) = match done.await {
                Ok(Ok(done)) => done,
                Ok(Err(e)) => return ToolOutcome::err(e),
                Err(e) => return ToolOutcome::err(format!("Tracing failed: {e}")),
            };
            let layered = scene["pictures"].is_object();
            let what = if layered { name_parts(ctx, &ctx.runtime.provider.config.model, &path, &mut scene).await.map_or(String::new(), |p| format!("What is what, by number in the list: {p}.\n")) } else { String::new() };
            let text = readable(&scene);
            if let Err(e) = super::fs_tools::save_made(ctx, &to, text.as_bytes()) {
                return ToolOutcome::err(e);
            }
            ctx.state.read_files.lock().unwrap().insert(path.clone());
            let forms = scene["forms"].as_array().map_or(0, Vec::len);
            let exact = scene["forms"].as_array().is_some_and(|f| f.iter().any(|f| f["pixels"].is_array() && f["material"].is_string()));
            let mut out = format!("{} as a scene of {forms} forms, in {}. Attached: the real one, then the scene painted.\nIt shows how the real one is built. {} For something of your own, keep what makes it belong (size, stance, proportions, how light falls, the materials' tones) and give it its own parts: draw new shapes and paint them with \"as\" after real pieces, until it is as finished as the real ones. The same parts in other colors are still theirs.\n", shown(&path), shown(&to), if exact { format!("{BUILT} ") } else { String::new() });
            out.push_str(&what);
            if text.len() <= 14_000 {
                out.push('\n');
                out.push_str(&text);
            }
            return ToolOutcome { output: out, is_error: false, image: picture.and_then(|p| attach(p, shown(&path))), further: Vec::new() };
        }
        let to = if to.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { to } else { to.with_extension("png") };
        let kept = to.with_extension("scene.json");
        let change = match &input["change"] {
            Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
            v => v.clone(),
        };
        // A change goes on from what this picture was painted from.
        let asked = match scene(input) {
            Scene::None if kept.is_file() => Scene::File(kept.display().to_string()),
            s => s,
        };
        let (mut scene, dir) = match asked {
            Scene::Given(s) => (s, ctx.cwd.clone()),
            Scene::File(f) => {
                let path = resolve_user_path(&f, &ctx.cwd);
                let read = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| format!("it is not valid JSON: {e}")));
                match read {
                    Ok(s) => (s, path.parent().map_or(ctx.cwd.clone(), Path::to_path_buf)),
                    Err(e) => return ToolOutcome::err(format!("Cannot use {}: {e}", path.display())),
                }
            }
            Scene::None => return ToolOutcome::err("Give scene (a .json file or the scene itself), or trace a real picture."),
        };
        // A file's scene names pictures nobody was asked about yet.
        for name in pictures(&scene) {
            let path = dir.join(&name).display().to_string();
            if !matches!(ctx.permissions.check("Read", &json!({"file_path": path})), Decision::Allow) {
                return ToolOutcome::err(format!("The scene uses {path}, which may not be read without asking. Read it first."));
            }
        }
        let like: Vec<PathBuf> = super::compare::paths_in(&input["like"]).iter().map(|p| resolve_user_path(p, &ctx.cwd)).collect();
        let before = change.as_object().filter(|c| !c.is_empty()).cloned().map(|change| {
            let before = scene.clone();
            swap(&mut scene, &change);
            before
        });
        let file = before.is_some().then(|| {
            // Beside the picture, so its pictures are named in full.
            for (_, p) in scene["pictures"].as_object_mut().into_iter().flatten() {
                if let Some(s) = p.as_str() {
                    *p = json!(dir.join(s).display().to_string());
                }
            }
            readable(&scene)
        });
        // Everything real this work names, to hold its finish against.
        let real: Vec<PathBuf> = like.iter().cloned().chain(pictures(&scene).iter().map(|p| dir.join(p))).collect();
        let painted = tokio::task::spawn_blocking(move || -> Result<_, String> {
            let mut done = meccha_paint::paint(&scene, &dir)?;
            if let Some(open) = before.and_then(|b| uncovered(&meccha_paint::paint(&b, &dir).ok()?.image, &done.image)) {
                done.notes.push(open);
            }
            done.notes.extend(flat(&done.detail, &real));
            let mut png = std::io::Cursor::new(Vec::new());
            done.image.write_to(&mut png, image::ImageFormat::Png).map_err(|e| e.to_string())?;
            Ok((png.into_inner(), done.image.dimensions(), done.forms, done.notes, done.plan))
        });
        let (png, (w, h), forms, notes, plan) = match painted.await {
            Ok(Ok(done)) => done,
            Ok(Err(e)) => return ToolOutcome::err(format!("Nothing was painted: {e}")),
            Err(e) => return ToolOutcome::err(format!("Painting failed: {e}")),
        };
        if let Err(e) = super::fs_tools::save_made(ctx, &to, &png) {
            return ToolOutcome::err(e);
        }
        let mut on = String::new();
        if let Some(text) = file {
            // Its own file from here on, whoever wrote it before.
            ctx.state.read_files.lock().unwrap().insert(kept.clone());
            if let Err(e) = super::fs_tools::save_made(ctx, &kept, text.as_bytes()) {
                return ToolOutcome::err(e);
            }
            on = format!("The scene is in {}; go on with change alone.\n", shown(&kept));
        }
        if let Some(held) = ctx.state.held.lock().unwrap().as_mut() {
            held.note(&to);
        }
        let mut out = format!("Painted {} ({w}×{h}, {forms} forms).\n{on}{}", shown(&to), notes.iter().map(|n| format!("- {n}\n")).collect::<String>());
        let mut picture = None;
        if !like.is_empty() {
            let result = to.clone();
            if let Ok(Ok(report)) = tokio::task::spawn_blocking(move || meccha_compare::compare_with_examples(&like, &result)).await {
                ctx.state.memory.note_outcome(&format!("Compare {} with real examples", shown(&to)), report.fits, "");
                out.push_str(&format!("{}\nAttached: the real ones, then yours at the right end, at one scale.", report.text));
                picture = report.picture;
            }
        }
        if picture.is_none() {
            picture = meccha_compare::row(&[png]);
            out.push_str("Attached: the picture enlarged.");
        }
        if let Some(both) = plan.and_then(|plan| under(picture.as_deref(), plan)) {
            picture = Some(both);
            out.push_str(" With it, enlarged: rulers in the scene's own pixels, and each form outlined with its number in the list.");
        }
        ToolOutcome { output: out, is_error: false, image: picture.and_then(|p| attach(p, shown(&to))), further: Vec::new() }
    })
}

/// The plan beside the picture where there is room, else under it.
fn under(picture: Option<&[u8]>, plan: image::RgbImage) -> Option<Vec<u8>> {
    let top = image::load_from_memory(picture?).ok()?.to_rgb8();
    let beside = top.width() + plan.width() + 12 <= 1_500;
    let (w, h, x, y) = if beside { (top.width() + plan.width() + 12, top.height().max(plan.height()), top.width() + 12, 0) } else { (top.width().max(plan.width()), top.height() + plan.height() + 12, 0, top.height() + 12) };
    let mut all = image::RgbImage::from_pixel(w, h, image::Rgb([222, 222, 222]));
    image::imageops::replace(&mut all, &top, 0, 0);
    image::imageops::replace(&mut all, &plan, x as i64, y as i64);
    let mut png = std::io::Cursor::new(Vec::new());
    all.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// The part a form belongs to: what its name says before the colon.
fn part_of(form: &Value) -> String {
    let name = form["name"].as_str().unwrap_or("");
    name.split_once(':').map_or(name, |(p, _)| p).trim().to_lowercase()
}

/// Put new forms where a part's layers were; everything else stays.
fn swap(scene: &mut Value, change: &serde_json::Map<String, Value>) {
    let mut forms: Vec<Value> = scene["forms"].as_array().cloned().unwrap_or_default();
    for (part, new) in change {
        let part = part.trim();
        let mut new: Vec<Value> = match new {
            Value::Array(a) => a.clone(),
            Value::Object(_) => vec![new.clone()],
            _ => Vec::new(),
        };
        for f in new.iter_mut().filter(|f| f.is_object()) {
            let name = f["name"].as_str().unwrap_or("").trim().to_string();
            f["name"] = json!(if name.is_empty() || name.eq_ignore_ascii_case(part) { part.to_string() } else if part_of(f) == part.to_lowercase() { name } else { format!("{part}: {name}") });
        }
        let mine = |f: &Value| part_of(f) == part.to_lowercase();
        // Its highest outline: small details of other parts stay on top.
        let at = forms.iter().rposition(|f| mine(f) && !f["pixels"].is_array()).or_else(|| forms.iter().rposition(|f| mine(f)));
        let at = at.map_or(forms.len(), |i| forms[..=i].iter().filter(|f| !mine(f)).count());
        forms.retain(|f| !mine(f));
        let at = at.min(forms.len());
        forms.splice(at..at, new);
    }
    scene["forms"] = Value::Array(forms);
}

/// What was drawn before and is empty now.
fn uncovered(before: &image::RgbaImage, now: &image::RgbaImage) -> Option<String> {
    let gone: Vec<(u32, u32)> = before.enumerate_pixels().filter(|(x, y, p)| p[3] > 127 && now.get_pixel_checked(*x, *y).is_some_and(|q| q[3] < 128)).map(|(x, y, _)| (x, y)).collect();
    let (x0, x1) = (gone.iter().map(|p| p.0).min()?, gone.iter().map(|p| p.0).max()?);
    let (y0, y1) = (gone.iter().map(|p| p.1).min()?, gone.iter().map(|p| p.1).max()?);
    (gone.len() >= 3).then(|| format!("{} pixels that were drawn are empty now, between [{x0}, {y0}] and [{x1}, {y1}]. Look at that place before and after: what was there, and is it missed?", gone.len()))
}

/// The forms with less in them than nearly every piece of the real ones.
fn flat(forms: &[(String, f32)], real: &[PathBuf]) -> Option<String> {
    let mut theirs: Vec<f32> = real.iter().collect::<std::collections::BTreeSet<_>>().into_iter().take(12).flat_map(|p| meccha_paint::detail(p)).collect();
    if theirs.len() < 4 {
        return None;
    }
    theirs.sort_by(f32::total_cmp);
    let (least, middle) = (theirs[theirs.len() / 10], theirs[theirs.len() / 2]);
    let mut mine: Vec<&(String, f32)> = forms.iter().filter(|(_, d)| *d < least * 0.8).collect();
    mine.sort_by(|a, b| a.1.total_cmp(&b.1));
    let named: Vec<String> = mine.iter().take(4).map(|(n, d)| format!("{n} ({d:.1})")).collect();
    (!named.is_empty()).then(|| format!("Flatter than the pieces of the real ones (step between neighbouring pixels {least:.1} and up, {middle:.1} in the middle): {}. Give each \"as\": the real piece most like it; your \"material\" keeps your colors.", named.join(", ")))
}

/// JSON with one form or material a line: short, and easy to edit.
fn readable(scene: &Value) -> String {
    let Some(o) = scene.as_object() else { return scene.to_string() };
    let mut out = String::from("{\n");
    for (i, (k, v)) in o.iter().enumerate() {
        let end = if i + 1 < o.len() { ",\n" } else { "\n" };
        match v {
            Value::Array(a) if k == "forms" => out.push_str(&format!("\"forms\": [\n{}\n]{end}", a.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(",\n"))),
            Value::Object(m) if k == "materials" => out.push_str(&format!("\"materials\": {{\n{}\n}}{end}", m.iter().map(|(k, v)| format!("{}: {v}", json!(k))).collect::<Vec<_>>().join(",\n"))),
            v => out.push_str(&format!("{}: {v}{end}", json!(k))),
        }
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_swapped_and_the_rest_stays() {
        let mut scene = json!({"forms": [{"name": "stand: brown"}, {"name": "shade: a", "shape": []}, {"name": "shade: b", "shape": []}, {"name": "switch"}, {"name": "shade: detail", "pixels": ["0"]}]});
        let change = json!({"Shade": [{"shape": [[0, 0]]}, {"name": "rim"}], "cord": {"name": "cord"}, "switch": []});
        swap(&mut scene, change.as_object().unwrap());
        let names: Vec<&str> = scene["forms"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["stand: brown", "Shade", "Shade: rim", "cord"]);
        let (full, mut open) = (image::RgbaImage::from_pixel(6, 6, image::Rgba([9, 9, 9, 255])), image::RgbaImage::from_pixel(6, 6, image::Rgba([9, 9, 9, 255])));
        assert!(uncovered(&full, &open).is_none());
        (1..4).for_each(|x| open.put_pixel(x, 2, image::Rgba([0; 4])));
        assert!(uncovered(&full, &open).unwrap().contains("between [1, 2] and [3, 2]"));
    }

    #[test]
    fn layers_are_named_from_any_wrapping() {
        let names = part_names("<think>{1}</think>Sure:\n```json\n{\"1\": \"lamp  shade\", \"2\": \"stand: left\", \"9\": \"x\", \"b\": \"y\", \"3\": \"\"}\n```", 3);
        assert_eq!(names.into_iter().collect::<Vec<_>>(), [(1, "lamp shade".to_string()), (2, "stand left".to_string())]);
        assert!(part_names("I cannot see it", 3).is_empty());
    }

    #[tokio::test]
    async fn paints_a_scene_beside_real_ones_and_opens_a_real_one_as_a_scene() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let run = |input: Value| {
            let ctx = &ctx;
            async move { crate::tools::execute_tool(ctx, "Paint", &input).await }
        };
        let scene = |c: &str| json!({"size": [40, 60], "colors": 24, "materials": {"skin": ["#7a4030", "#f0b090", "#fff0e0"]}, "forms": [
            {"name": "body", "material": c, "shape": [[10, 25], [30, 25], [32, 55], [8, 55]], "folds": [{"line": [[14, 30], [18, 50]], "width": 1.5, "dark": 0.2}]},
            {"name": "head", "material": "skin", "ellipse": [20, 15, 9, 11]},
            {"name": "eyes", "at": [16, 14], "pixels": ["k...k"], "key": {"k": "#102030"}}]});
        for (i, c) in ["#335588", "#884433", "#338855"].iter().enumerate() {
            let made = run(json!({"to": format!("real/{i}.png"), "scene": scene(c)})).await;
            assert!(!made.is_error && made.image.is_some() && made.output.contains("40×60, 3 forms"), "{}", made.output);
        }
        let traced = run(json!({"to": "one.json", "trace": "real/0.png"})).await;
        assert!(!traced.is_error && traced.output.contains("as a scene of") && traced.image.is_some(), "{}", traced.output);
        let again = run(json!({"to": "mine.png", "scene": "one.json", "like": ["real/0.png", "real/1.png", "real/2.png"]})).await;
        assert!(!again.is_error && again.output.contains("against 3 real examples"), "{}", again.output);
        assert_eq!(ctx.state.memory.take_outcomes().len(), 1);
        for bad in [json!({"to": "x.png"}), json!({"to": "x.png", "scene": {"size": [10, 10]}}), json!({"scene": scene("#fff")}), json!({"to": "x.png", "scene": "gone.json"})] {
            assert!(run(bad.clone()).await.is_error, "{bad}");
        }
        // A file that was there before and nobody opened stays.
        std::fs::write(dir.path().join("theirs.png"), "x").unwrap();
        assert!(run(json!({"to": "theirs.png", "scene": scene("#335588")})).await.output.contains("already exists"));
    }

    #[test]
    fn what_it_makes_is_a_write_and_what_it_uses_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let check = |deny: &[&str], input: &Value| {
            let rules = crate::context::PermissionsSettings { deny: deny.iter().map(|d| d.to_string()).collect(), ..Default::default() };
            crate::permissions::PermissionEngine::new(dir.path().to_path_buf(), vec![], crate::config::PermissionMode::AcceptEdits, false, &rules, &[], &[]).check("Paint", input)
        };
        let call = json!({"to": "out/a.png", "like": ["real/a.png"], "scene": {"materials": {"m": {"from": "tones/b.png"}}, "forms": [{"picture": "parts/c.png"}]}});
        assert!(matches!(check(&[], &call), Decision::Allow));
        for rule in ["Write(out/**)", "Read(real/**)", "Read(tones/**)", "Read(parts/**)"] {
            assert!(matches!(check(&[rule], &call), Decision::Deny(_)), "{rule}");
        }
    }
}
