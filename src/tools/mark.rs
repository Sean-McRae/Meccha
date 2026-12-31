//! Mark: shows in a picture where something is, and covers what others must
//! not read (the drawing is in `meccha_pixels::mark`, the pictures seen
//! earlier are in [`crate::kept`]).

use super::{ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::kept::{self, Shown};
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use meccha_pixels::ink::Ink;
use meccha_pixels::mark::{Kind, Mark, Place, Plan};
use meccha_pixels::Picture;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const NAME: &str = "Mark";

pub(super) const KINDS: &[(&str, Kind)] = &[
    ("box", Kind::Box),
    ("circle", Kind::Circle),
    ("arrow", Kind::Arrow),
    ("highlight", Kind::Highlight),
    ("number", Kind::Number),
    ("label", Kind::Label),
    ("inset", Kind::Inset),
    ("cover", Kind::Cover),
];

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        NAME,
        "Shows in a picture where something is, for somebody who will read a report, a guide or an answer. The picture stays as it is; a new file is made, in the same size, and shown to you: check that every mark lies where you mean it and hides nothing that matters.\n\
         Every picture you were shown by Computer or Browser in this chat is still there in full size, also those of long ago: name it by its number or path. Without marks it is only saved under the name you give.\n\
         Marks: box, circle, arrow and highlight show a place. number puts a numbered disc beside it, for steps. label writes words beside it. inset shows the place larger, for small things. cover paints it black for good: use it for tokens, passwords, cookies, names and whatever else the readers must not have; the same must then not stand in the text either.\n\
         \"at\" is [x, y, width, height] in the pixels of the picture as you saw it, or, in a picture of a program, the words on the control.",
        json!({
            "type": "object",
            "properties": {
                "picture": {"type": ["string", "integer"], "description": "The number of a picture Computer gave you or a helper, the path of one from Browser, or any picture file."},
                "marks": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "do": {"type": "string", "enum": KINDS.iter().map(|k| k.0).collect::<Vec<_>>()},
                            "at": {"type": ["array", "string"], "items": {"type": "number"}, "description": "[x, y, width, height], or the words on a control."},
                            "text": {"type": "string", "description": "number: the number. label: the words. With any other mark: words written beside it."},
                            "color": {"type": "string", "description": "Default red, highlight yellow."},
                            "times": {"type": "number", "description": "inset: how many times as large."}
                        },
                        "required": ["do", "at"]
                    }
                },
                "to": {"type": "string", "description": "The file to make, such as pictures/2.png."},
                "size": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "Only where you were shown a file smaller or larger than it is: [width, height] of what you saw, so that your places fit."}
            },
            "required": ["picture", "to"]
        }),
    )
}

fn asked(input: &Value) -> Option<String> {
    match &input["picture"] {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().trim_start_matches("Picture ").trim_start_matches("picture ").to_string()),
        _ => None,
    }
}

pub fn access(input: &Value) -> super::registry::Access {
    // One that was shown in this chat is known already.
    let from = asked(input).filter(|p| p.parse::<u32>().is_err());
    super::registry::Access::Makes { file: input["to"].as_str().unwrap_or("").to_string(), from: from.into_iter().collect() }
}

/// `[x, y, w, h]`, `[x, y]` or the same with names.
fn numbers(at: &Value) -> Option<Vec<f32>> {
    let one = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).map(|n| n as f32);
    let all: Vec<f32> = match at {
        Value::Array(a) => a.iter().map(one).collect::<Option<_>>()?,
        Value::Object(o) => {
            let get = |keys: [&str; 2]| keys.iter().find_map(|k| one(o.get(*k)?));
            [Some(get(["x", "left"])?), Some(get(["y", "top"])?), get(["w", "width"]), get(["h", "height"])].into_iter().flatten().collect()
        }
        // Some models send the list as text.
        Value::String(s) => {
            let inner = s.trim().strip_prefix('[')?.strip_suffix(']')?;
            inner.split(',').map(|n| n.trim().parse().ok()).collect::<Option<_>>()?
        }
        _ => return None,
    };
    (matches!(all.len(), 2 | 4) && all.iter().all(|n| n.is_finite())).then_some(all)
}

/// In one line and next to each other, one in the other, or a label right
/// above its field, which is higher than the label.
fn together(a: &[i32; 4], b: &[i32; 4]) -> bool {
    let high = a[3].min(b[3]).max(1);
    let (top, low) = if a[1] <= b[1] { (a, b) } else { (b, a) };
    if (top[0] - low[0]).abs() <= high && (0..=high).contains(&(low[1] - top[1] - top[3])) && low[3] * 2 >= top[3] * 3 {
        return true;
    }
    let shared = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    let gap = a[0].max(b[0]) - (a[0] + a[2]).min(b[0] + b[2]);
    shared * 2 >= high && gap <= high * 2
}

fn around(a: &[i32; 4], b: &[i32; 4]) -> [i32; 4] {
    let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
    [x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y]
}

/// Where the words are in the picture as it was seen.
fn by_words(words: &str, shown: Option<&Shown>) -> Result<[f32; 4], String> {
    let Some(shown) = shown.filter(|s| !s.words.is_empty()) else {
        return Err(format!("what stands where in this picture is not known, so \"{words}\" cannot be found by its words: say its place as [x, y, width, height]. Of a program the words are known once its controls were listed (Computer, action state) before the picture was taken"));
    };
    let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let want = plain(words);
    let pick = |fits: &dyn Fn(&str) -> bool| shown.words.iter().filter(|(name, _)| fits(&plain(name))).collect::<Vec<_>>();
    let mut found = pick(&|n| n == want);
    if found.is_empty() {
        found = pick(&|n| n.contains(&want));
    }
    // A field and the label beside it, a button and the words on it have one
    // name and are one thing.
    let mut places: Vec<(&str, [i32; 4])> = Vec::new();
    for (name, at) in found {
        match places.iter_mut().find(|p| plain(p.0) == plain(name) && together(&p.1, at)) {
            Some(p) => p.1 = around(&p.1, at),
            None => places.push((name, *at)),
        }
    }
    match places[..] {
        [(_, at)] => Ok(at.map(|n| n as f32)),
        [] => {
            let some: Vec<String> = shown.words.iter().take(12).map(|(name, _)| format!("\"{}\"", super::truncate_text(name, 40))).collect();
            Err(format!("\"{words}\" is not among what was read there. There is: {}. Or say its place as [x, y, width, height]", some.join(", ")))
        }
        _ => {
            let all: Vec<String> = places.iter().take(8).map(|(name, at)| format!("\"{}\" at {at:?}", super::truncate_text(name, 40))).collect();
            Err(format!("\"{words}\" fits {} places: {}. Say which one by its place", places.len(), all.join(", ")))
        }
    }
}

fn color(said: &str) -> Result<[u8; 3], String> {
    const NAMED: &[(&str, [u8; 3])] = &[
        ("red", meccha_pixels::mark::RED),
        ("orange", [240, 130, 20]),
        ("yellow", [255, 226, 40]),
        ("green", [30, 150, 70]),
        ("blue", [28, 100, 220]),
        ("purple", [130, 60, 190]),
        ("pink", [230, 60, 150]),
        ("black", [0, 0, 0]),
        ("white", [255, 255, 255]),
    ];
    let said = said.trim().to_lowercase();
    if let Some((_, c)) = NAMED.iter().find(|(n, _)| *n == said) {
        return Ok(*c);
    }
    let digits = said.strip_prefix('#').unwrap_or(&said);
    let digits = if digits.len() == 3 { digits.chars().flat_map(|c| [c, c]).collect() } else { digits.to_string() };
    let part = |at: usize| digits.get(at..at + 2).and_then(|d| u8::from_str_radix(d, 16).ok());
    match (digits.len(), part(0), part(2), part(4)) {
        (6, Some(r), Some(g), Some(b)) => Ok([r, g, b]),
        _ => Err(format!("\"{said}\" is no color: say one like \"red\" or \"#e02020\"")),
    }
}

/// Whether a place is that of a control named by its words, and not measured
/// in the picture.
pub(super) fn by_name(at: &Value) -> bool {
    numbers(at).is_none()
}

/// One place, in the pixels of the picture as it was seen.
pub(super) fn place(at: &Value, shown: Option<&Shown>) -> Result<[f32; 4], String> {
    let place = match numbers(at) {
        Some(n) => match n[..] {
            [x, y, w, h] => [x, y, w, h],
            // A point: enough around it to be seen.
            [x, y] => [x - 6.0, y - 6.0, 12.0, 12.0],
            _ => return Err("at is [x, y, width, height]".into()),
        },
        None => match at.as_str().filter(|s| !s.trim().is_empty()) {
            Some(words) => by_words(words, shown)?,
            None => return Err("at is missing: [x, y, width, height], or the words on a control".into()),
        },
    };
    if place[2] <= 0.0 || place[3] <= 0.0 {
        return Err(format!("{place:?} has no size: at is [x, y, width, height]"));
    }
    Ok(place)
}

/// What is asked for, in the pixels of the file. `scale` is what a pixel as
/// seen is there.
pub(super) fn marks(input: &Value, shown: Option<&Shown>, scale: (f32, f32)) -> Result<Vec<Mark>, String> {
    let given = match &input["marks"] {
        Value::Null => return Ok(Vec::new()),
        Value::Array(all) => all.clone(),
        one @ Value::Object(_) => vec![one.clone()],
        Value::String(s) => serde_json::from_str(s).map_err(|e| format!("marks cannot be read: {e}"))?,
        _ => return Err("marks is a list, such as [{\"do\":\"box\",\"at\":[10,20,120,30]}]".into()),
    };
    let mut out = Vec::new();
    let mut counted = 0;
    for (i, m) in given.iter().enumerate() {
        let bad = |why: String| format!("mark {}: {why}", i + 1);
        let named = ["do", "type", "kind", "shape"].iter().find_map(|k| m[*k].as_str()).unwrap_or("").trim().to_lowercase();
        let known = match named.as_str() {
            "rectangle" | "rect" => "box",
            "ellipse" => "circle",
            "zoom" | "magnify" => "inset",
            "redact" | "hide" | "blur" => "cover",
            "text" => "label",
            other => other,
        };
        let Some((_, kind)) = KINDS.iter().find(|(n, _)| *n == known) else {
            return Err(bad(format!("do is one of {}", KINDS.iter().map(|k| k.0).collect::<Vec<_>>().join(", "))));
        };
        let said = if m["at"].is_null() { m } else { &m["at"] };
        let place = place(said, shown).map_err(bad)?;
        let mut text = match &m["text"] {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        match kind {
            Kind::Number => {
                counted += 1;
                if text.is_empty() {
                    text = counted.to_string();
                }
            }
            Kind::Label if text.is_empty() => return Err(bad("a label needs text".into())),
            _ => {}
        }
        let color = m["color"].as_str().map(color).transpose().map_err(bad)?;
        let at = Place::new(place[0] * scale.0, place[1] * scale.1, place[2] * scale.0, place[3] * scale.1);
        out.push(Mark { kind: *kind, at, text, color, times: m["times"].as_f64().map(|t| t as f32), snug: by_name(said) });
    }
    Ok(out)
}

/// Long, one piece, letters and figures mixed: nobody writes such a word.
fn like_a_key(word: &str) -> bool {
    let count = |is: fn(&char) -> bool| word.chars().filter(is).count();
    // One that is known is written down by its name only.
    word.contains("‹secret:") || word.len() >= 20 && count(char::is_ascii_digit) >= 4 && count(char::is_ascii_alphabetic) >= 4 && word.chars().all(|c| c.is_ascii_alphanumeric() || "_-+.~".contains(c)) && crate::security::secrets::secret_value(word)
}

/// Words that stood there and look like a key, with nothing covered on them.
fn open_secrets(shown: &Shown, marks: &[Mark], scale: (f32, f32)) -> Vec<String> {
    let covered = |at: &[i32; 4]| {
        let place = Place::new(at[0] as f32 * scale.0, at[1] as f32 * scale.1, at[2] as f32 * scale.0, at[3] as f32 * scale.1);
        // A line often says what the key is for as well: half of it will do.
        let half = place.w * place.h / 2.0;
        marks.iter().filter(|m| m.kind == Kind::Cover).map(|m| m.at.within(&place)).any(|both| both.w * both.h > half.max(0.0))
    };
    let mut out: Vec<String> = Vec::new();
    for (words, _) in shown.words.iter().filter(|(_, at)| !covered(at)) {
        for word in words.split(|c: char| c.is_whitespace() || "=;,\"'<>()".contains(c)) {
            if like_a_key(word) {
                let begins: String = word.chars().take(6).collect();
                let one = format!("{begins}…");
                if !out.contains(&one) {
                    out.push(one);
                }
            }
        }
    }
    out
}

/// What stood where each mark is drawn now, in words for the agent. `over`:
/// the points each one is drawn on.
fn hidden(over: &[Vec<u32>], marks: &[Mark], ink: &Ink, wide: u32, words: &[(String, [i32; 4])], scale: (f32, f32)) -> Vec<String> {
    let known: Vec<(&str, Place)> = words.iter().map(|(name, at)| (name.trim(), Place::new(at[0] as f32 * scale.0, at[1] as f32 * scale.1, at[2] as f32 * scale.0, at[3] as f32 * scale.1))).filter(|(name, _)| !name.is_empty()).collect();
    over.iter().zip(marks).map(|(over, mark)| {
        // Those are meant to, or let it through.
        if matches!(mark.kind, Kind::Cover | Kind::Highlight) {
            return String::new();
        }
        let on: Vec<(f32, f32)> = over.iter().map(|n| (n % wide, n / wide)).filter(|(x, y)| ink.at(*x, *y)).map(|(x, y)| (x as f32, y as f32)).collect();
        let inside = |at: &Place, x: f32, y: f32| x >= at.x && x < at.x + at.w && y >= at.y && y < at.y + at.h;
        let mut names: Vec<String> = Vec::new();
        for (name, at) in &known {
            let all = ink.share(at) * at.w * at.h;
            let gone = on.iter().filter(|(x, y)| inside(at, *x, *y)).count() as f32;
            if gone >= 8.0 && gone >= all * 0.1 {
                let name = format!("\"{}\"", super::truncate_text(name, 40));
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        if !names.is_empty() {
            let more = if names.len() > 4 { format!(" and {} more", names.len() - 4) } else { String::new() };
            return format!("; hides {}{more}", names[..names.len().min(4)].join(", "));
        }
        // A photograph has something everywhere.
        let some = on.len() >= 60 && on.len() * 100 > over.len() && on.len() * 4 < over.len();
        let Some((x, y)) = on.first().filter(|_| some && known.is_empty()) else { return String::new() };
        let (left, top, right, bottom) = on.iter().fold((*x, *y, *x, *y), |a, (x, y)| (a.0.min(*x), a.1.min(*y), a.2.max(*x), a.3.max(*y)));
        format!("; hides something that stands at [{left:.0},{top:.0},{:.0},{:.0}]", right - left + 1.0, bottom - top + 1.0)
    }).collect()
}

struct Made {
    file: Vec<u8>,
    size: (u32, u32),
    said: Vec<String>,
}

fn make(from: &Path, shown: Option<&Shown>, input: &Value, jpeg: bool) -> Result<Made, String> {
    let bytes = std::fs::read(from).map_err(|e| format!("Cannot read {}: {e}", from.display()))?;
    let picture = Picture::read(&bytes).ok_or_else(|| format!("{} is no picture that can be read (PNG, JPEG, GIF, WebP or BMP)", from.display()))?;
    drop(bytes);
    let (w, h) = picture.size();
    let said = numbers(&input["size"]).filter(|n| n.len() == 2 && n[0] >= 1.0 && n[1] >= 1.0).map(|n| (n[0], n[1]));
    let seen = said.or(shown.map(|s| (s.seen.0 as f32, s.seen.1 as f32))).filter(|s| s.0 >= 1.0 && s.1 >= 1.0).unwrap_or((w as f32, h as f32));
    let scale = (w as f32 / seen.0, h as f32 / seen.1);
    let marks = marks(input, shown, scale)?;
    // Pixels and nothing else: what a file says beside them stays behind.
    let mut pixels = picture.flat();
    let ink = Ink::of(&pixels);
    let plan = Plan::new(&pixels, &ink, &Place::new(0.0, 0.0, w as f32, h as f32), &marks, 1.0)?;
    let hidden = hidden(&plan.over(&pixels), &marks, &ink, w, shown.map_or(&[][..], |s| &s.words[..]), scale);
    plan.paint(&mut pixels, |_| true);
    let lies = plan.lies();
    let mut out: Vec<String> = marks.iter().zip(&lies).zip(hidden).enumerate().map(|(i, ((m, at), hides))| {
        let kind = KINDS.iter().find(|k| k.1 == m.kind).map_or("", |k| k.0);
        let words = if m.text.is_empty() { String::new() } else { format!(" \"{}\"", super::truncate_text(&m.text, 60)) };
        format!("{}. {kind}{words} at [{:.0},{:.0},{:.0},{:.0}]{hides}", i + 1, at.x, at.y, at.w, at.h)
    }).collect();
    if let Some(open) = shown.map(|s| open_secrets(s, &marks, scale)).filter(|o| !o.is_empty()) {
        out.push(format!("Still to be read in it, and it looks like a key: {}. If this is for others, cover it.", open.join(", ")));
    }
    let made = Picture::of(image::DynamicImage::ImageRgb8(pixels));
    let file = if jpeg { made.jpeg(92).map(|j| j.to_vec()) } else { made.png(usize::MAX) };
    Ok(Made { file: file.ok_or("the picture could not be written")?, size: (w, h), said: out })
}

/// The picture that is meant: its file, and what is known of it.
fn meant(ctx: &ToolContext, name: &str) -> Result<(PathBuf, Option<Shown>), String> {
    kept::settled();
    let there = kept::find(&ctx.session_dir, name);
    if name.parse::<u32>().is_err() {
        let path = resolve_user_path(name, &ctx.cwd);
        if path.is_file() {
            let shown = there.and_then(Result::ok).map(|t| t.0).filter(|s| Path::new(&s.name) == path);
            // One that was saved by name is the same picture still.
            let shown = shown.or_else(|| kept::copied(&ctx.session_dir, &path));
            return Ok((path, shown));
        }
    }
    match there {
        Some(Ok((shown, path))) => Ok((path, Some(shown))),
        Some(Err(gone)) => Err(gone),
        None => {
            let last = kept::latest(&ctx.session_dir, 5);
            let last = if last.is_empty() { "No picture is kept in this chat yet.".into() } else { format!("The last ones: {last}.") };
            Err(format!("there is no picture {name}. {last}"))
        }
    }
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let Some(name) = asked(input) else { return ToolOutcome::err("picture is missing: the number or the path of the picture.") };
        let Some(to) = input["to"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(|t| resolve_user_path(t, &ctx.cwd)) else {
            return ToolOutcome::err("to is missing: the file to make.");
        };
        let ends = |kinds: &[&str]| to.extension().is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)));
        let jpeg = ends(&["jpg", "jpeg"]);
        let to = if jpeg || ends(&["png"]) { to } else { to.with_extension("png") };
        let (context, input, file) = (ctx.clone(), input.clone(), to.clone());
        let made = tokio::task::spawn_blocking(move || {
            let (from, shown) = meant(&context, &name)?;
            let same = |a: &Path| meccha_sys::path::canonicalize(&a).ok();
            if same(&from).is_some_and(|f| Some(f) == same(&file)) {
                return Err("the picture itself stays as it is: give the marked one another name in \"to\"".to_string());
            }
            make(&from, shown.as_ref(), &input, jpeg)
        });
        let made = match made.await {
            Ok(Ok(made)) => made,
            Ok(Err(why)) => return ToolOutcome::err(format!("Nothing was made: {why}.")),
            Err(e) => return ToolOutcome::err(format!("Nothing was made: {e}")),
        };
        if let Err(e) = super::fs_tools::save_made(ctx, &to, &made.file) {
            return ToolOutcome::err(e);
        }
        let shown = super::fs_tools::rel_display(&ctx.cwd, &to);
        let (w, h) = made.size;
        let picture = super::picture::whole(&made.file, if jpeg { "image/jpeg" } else { "image/png" }, shown.clone(), w, h);
        let scaled = match &picture {
            crate::provider::Block::Image { width, height, .. } if (*width, *height) != (w, h) => format!(" Shown at {width}x{height}."),
            _ => String::new(),
        };
        let mut said = format!("Made {shown} ({w}x{h}).");
        for line in &made.said {
            said.push('\n');
            said.push_str(line);
        }
        ToolOutcome { output: format!("{said}\n{}{scaled}", super::fs_tools::IMAGE_ATTACHED), is_error: false, image: Some(picture) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn seen(size: (u32, u32), words: &[(&str, [i32; 4])]) -> Shown {
        Shown { name: "4".into(), seen: size, words: words.iter().map(|(w, at)| (w.to_string(), *at)).collect(), ..Shown::default() }
    }

    /// A light picture with one small dark block in it, whose place is known.
    fn file(at: &Path, size: (u32, u32), block: [u32; 4]) -> PathBuf {
        let path = at.join("shot.png");
        let inside = |x: u32, y: u32| x >= block[0] && x < block[0] + block[2] && y >= block[1] && y < block[1] + block[3];
        RgbImage::from_fn(size.0, size.1, |x, y| if inside(x, y) { Rgb([10, 20, 30]) } else { Rgb([240, 240, 240]) }).save(&path).unwrap();
        path
    }

    fn pixels(made: &Made) -> RgbImage {
        image::load_from_memory(&made.file).unwrap().to_rgb8()
    }

    // A window of 3000 by 1500 pixels, shown to the model at 1500 by 750, on a
    // screen of any scaling: its places are those of what it saw.
    #[test]
    fn places_are_those_of_the_picture_as_it_was_seen() {
        let at = tempfile::tempdir().unwrap();
        for (size, shown) in [((3_000, 1_500), (1_500, 750)), ((1_500, 900), (1_000, 600)), ((200, 100), (800, 400))] {
            let k = (size.0 as f32 / shown.0 as f32, size.1 as f32 / shown.1 as f32);
            let block = [size.0 / 2, size.1 / 2, size.0 / 10, size.1 / 10];
            let from = file(at.path(), size, block);
            let as_seen: Vec<u32> = block.iter().zip([k.0, k.1, k.0, k.1]).map(|(n, k)| (*n as f32 / k).round() as u32).collect();
            let said = json!({"marks": [{"do": "cover", "at": as_seen}]});
            let made = make(&from, Some(&seen(shown, &[])), &said, false).unwrap();
            let p = pixels(&made);
            assert_eq!(made.size, size, "it keeps its own size");
            assert!(!p.pixels().any(|c| c.0 == [10, 20, 30]), "all of it is covered: {size:?}");
            let black = p.pixels().filter(|c| c.0 == [0, 0, 0]).count() as u32;
            let (least, most) = (block[2] * block[3], (block[2] + 6) * (block[3] + 6));
            assert!((least..=most).contains(&black), "{black} of {least} to {most}");
        }
    }

    // Of a part of the window that was shown larger, the places are that part's.
    #[test]
    fn places_hold_in_a_part_that_was_looked_at_closely() {
        let at = tempfile::tempdir().unwrap();
        let from = file(at.path(), (400, 300), [100, 80, 20, 10]);
        let made = make(&from, Some(&seen((400, 300), &[("Save", [100, 80, 20, 10])])), &json!({"marks": [{"do": "cover", "at": "save"}]}), false).unwrap();
        assert!(!pixels(&made).pixels().any(|c| c.0 == [10, 20, 30]));
        // A size that was said counts before what is known.
        let made = make(&from, None, &json!({"size": [800, 600], "marks": {"do": "cover", "at": "[200, 160, 40, 20]"}}), false).unwrap();
        assert!(!pixels(&made).pixels().any(|c| c.0 == [10, 20, 30]));
    }

    #[test]
    fn a_control_is_found_by_its_words() {
        let shown = seen((400, 300), &[("Save booking", [10, 10, 90, 20]), ("Save", [10, 40, 40, 20]), ("Delete", [10, 70, 40, 20]), ("Delete all", [60, 70, 60, 20])]);
        assert_eq!(by_words("save", Some(&shown)), Ok([10.0, 40.0, 40.0, 20.0]));
        assert_eq!(by_words("booking", Some(&shown)), Ok([10.0, 10.0, 90.0, 20.0]));
        // Two buttons beside each other are not one: they have other names.
        assert!(by_words("elete", Some(&shown)).unwrap_err().contains("fits 2 places"));
        // A label above its field; two buttons close above each other are two.
        let stacked = |second| by_words("Boat", Some(&seen((400, 300), &[("Boat", [48, 99, 123, 16]), ("Boat", second)])));
        assert_eq!(stacked([48, 121, 300, 38]).unwrap(), [48.0, 99.0, 300.0, 60.0]);
        assert!(stacked([48, 117, 123, 16]).is_err() && stacked([48, 160, 300, 38]).is_err());
        assert!(by_words("Edit", Some(&seen((400, 300), &[("Edit", [10, 70, 40, 20]), ("Edit", [10, 170, 40, 20])]))).unwrap_err().contains("fits 2 places"));
        // A label, its field beside it, and the words in the field's button.
        let form = seen((400, 300), &[("Berth", [10, 40, 60, 20]), ("Berth", [90, 36, 200, 28]), ("Save", [10, 90, 80, 30]), ("Save", [30, 96, 40, 18])]);
        assert_eq!((by_words("Berth", Some(&form)), by_words("Save", Some(&form))), (Ok([10.0, 36.0, 280.0, 28.0]), Ok([10.0, 90.0, 80.0, 30.0])));
        assert!(by_words("Print", Some(&shown)).unwrap_err().contains("There is: \"Save booking\""));
        assert!(by_words("Save", None).unwrap_err().contains("[x, y, width, height]"));
    }

    #[test]
    fn what_looks_like_a_key_and_is_not_covered_is_said() {
        let at = tempfile::tempdir().unwrap();
        let from = file(at.path(), (400, 300), [10, 10, 5, 5]);
        let key = "sess_live_9f3k2m7q4x8v1b6n5c0z";
        let shown = seen((400, 300), &[(&format!("Cookie: session={key}"), [20, 50, 300, 20]), ("Send", [20, 90, 50, 20])]);
        let said = |marks: Value| make(&from, Some(&shown), &json!({"marks": marks}), false).unwrap().said.join("\n");
        let open = said(json!([{"do": "box", "at": "Send"}]));
        assert!(open.contains("looks like a key: sess_l…") && !open.contains(key), "{open}");
        assert!(!said(json!([{"do": "cover", "at": [90, 50, 230, 20]}])).contains("looks like a key"));
    }

    // In a picture full of rows a label has to lie on some: the agent hears on
    // which, and that something is there where no words are known.
    #[test]
    fn what_a_mark_hides_is_said() {
        let at = tempfile::tempdir().unwrap();
        let path = at.path().join("rows.png");
        let draw = |rows: u32| RgbImage::from_fn(400, 300, |x, y| if (y / 21) < rows && y % 21 >= 5 && y % 21 < 17 && x % 12 < 2 && (12..388).contains(&x) { Rgb([40; 3]) } else { Rgb([245; 3]) }).save(&path).unwrap();
        let rows: Vec<(String, [i32; 4])> = (0..14).map(|n| (format!("Request {n}"), [0, n * 21 + 4, 400, 14])).collect();
        let shown = Shown { words: rows, ..seen((400, 300), &[]) };
        let one = json!({"marks": {"do": "box", "at": [0, 88, 400, 14], "text": "This one"}});
        draw(15);
        let said = make(&path, Some(&shown), &one, false).unwrap().said.join("\n");
        assert!(said.contains("; hides \"Request ") && !said.contains("\"Request 4\""), "{said}");
        let said = make(&path, None, &one, false).unwrap().said.join("\n");
        assert!(said.contains("; hides something that stands at ["), "{said}");
        // Below them there is room.
        draw(5);
        let said = make(&path, None, &one, false).unwrap().said.join("\n");
        assert!(!said.contains("hides"), "{said}");
    }

    #[test]
    fn what_the_file_says_beside_its_pixels_stays_behind() {
        let at = tempfile::tempdir().unwrap();
        let path = at.path().join("noted.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(&path).unwrap(), 40, 30);
        encoder.set_color(png::ColorType::Rgb);
        encoder.add_ztxt_chunk("note".into(), "secret words".into()).unwrap();
        encoder.write_header().unwrap().write_image_data(&[200; 40 * 30 * 3]).unwrap();
        let made = make(&path, None, &json!({}), false).unwrap();
        assert!(!made.file.windows(4).any(|w| [b"zTXt", b"tEXt", b"iTXt", b"eXIf"].iter().any(|k| w == *k)));
        assert_eq!(made.size, (40, 30));
    }

    // As the agent does it: a picture of a while ago, by its number.
    #[tokio::test]
    async fn a_picture_seen_earlier_is_marked_by_its_number() {
        let at = tempfile::tempdir().unwrap();
        let mut ctx = crate::tools::tests::test_context(at.path());
        std::fs::write(at.path().join("one.jsonl"), "").unwrap();
        ctx.session_dir = at.path().join("one.files");
        let picture = meccha_desk::picture::Picture { w: 400, h: 300, rgb: vec![230; 400 * 300 * 3] };
        kept::keep(&ctx.session_dir, kept::Source::Pixels(picture), Shown { name: "7".into(), ..seen((400, 300), &[("Save", [100, 80, 60, 20])]) });
        let out = run(&ctx, &json!({"picture": 7, "marks": [{"do": "cover", "at": "Save"}], "to": "report/one"})).await;
        assert!(!out.is_error && out.image.is_some() && out.output.contains("400x300"), "{}", out.output);
        let made = image::open(at.path().join("report/one.png")).unwrap().to_rgb8();
        assert_eq!((made.get_pixel(130, 90).0, made.get_pixel(20, 20).0), ([0, 0, 0], [230, 230, 230]));
        // Without marks it is a copy.
        let out = run(&ctx, &json!({"picture": "7", "to": "report/two.png"})).await;
        assert!(!out.is_error && image::open(at.path().join("report/two.png")).unwrap().to_rgb8().pixels().all(|p| p.0 == [230; 3]), "{}", out.output);
        let out = run(&ctx, &json!({"picture": 9, "to": "report/three.png"})).await;
        assert!(out.is_error && out.output.contains("there is no picture 9. The last ones: 7"), "{}", out.output);
        // One that was saved by name is still known by its words, until it is
        // another picture.
        let saved = at.path().join("saved.png");
        let paint = |c: u8| RgbImage::from_pixel(400, 300, Rgb([c; 3])).save(&saved).unwrap();
        let mark = json!({"picture": "saved.png", "marks": [{"do": "cover", "at": "Save"}], "to": "report/four.png"});
        paint(230);
        kept::copy_is(&ctx.session_dir, &saved, "7");
        let out = run(&ctx, &mark).await;
        assert!(!out.is_error, "{}", out.output);
        paint(90);
        std::fs::File::options().write(true).open(&saved).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        let out = run(&ctx, &mark).await;
        assert!(out.is_error && out.output.contains("is not known"), "{}", out.output);
        // A file stays as it was.
        let out = run(&ctx, &json!({"picture": "report/two.png", "marks": [{"do": "box", "at": [5, 5, 50, 50]}], "to": "report/two.png"})).await;
        assert!(out.is_error && out.output.contains("another name"), "{}", out.output);
    }

    #[test]
    fn a_mark_that_cannot_be_read_says_which_one_and_why() {
        let e = |m: Value| marks(&json!({"marks": m}), None, (1.0, 1.0)).unwrap_err();
        assert!(e(json!([{"do": "box", "at": [1, 2, 3, 4]}, {"do": "star", "at": [1, 2, 3, 4]}])).starts_with("mark 2: do is one of box, circle"));
        assert!(e(json!([{"do": "box"}])).contains("at is missing"));
        assert!(e(json!([{"do": "box", "at": [5, 5, 0, 9]}])).contains("has no size"));
        assert!(e(json!([{"do": "label", "at": [5, 5, 9, 9]}])).contains("needs text"));
        assert!(e(json!([{"do": "box", "at": [5, 5, 9, 9], "color": "reddish"}])).contains("is no color"));
        let ok = marks(&json!({"marks": [{"type": "rect", "x": 1, "y": 2, "width": 3, "height": 4}, {"do": "number", "at": [9, 9]}, {"do": "number", "at": [30, 9]}]}), None, (2.0, 2.0)).unwrap();
        assert_eq!((ok[0].at, ok[1].text.as_str(), ok[2].text.as_str()), (Place::new(2.0, 4.0, 6.0, 8.0), "1", "2"));
    }
}
