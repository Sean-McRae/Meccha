//! Read with `look`: the pages of a PDF, a Word, PowerPoint or Excel file as
//! pictures. The office program that is there draws them, else Meccha does
//! (`meccha_office`), in a browser of its own that is signed in nowhere and
//! shows nothing. The answer says who drew, and what the drawing lacks.

use super::office::{self, Drawn, Folder, Kind};
use super::{readers, ToolContext, ToolOutcome};
use crate::browser::{BrowserInstance, EvalOptions, EventFilter, Page};
use image::RgbImage;
use meccha_office::{docs, slides, Book, Drawing, Zip};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The longer side of a page as it is shown, in pixels: what a model sees
/// without making it smaller.
const SIDE: u32 = 1600;
/// Pages on one sheet that can still be judged, where nobody said how many.
const AT_ONCE: usize = 9;
/// As sharp as a part of a page is drawn.
const SHARPEST: f64 = 4.0;
/// The numbers of a document whose length is not known yet.
const MANY: usize = 5_000;

type Part = (f64, f64, f64, f64);

/// What is asked of a drawing: pages by number, how sharp, which part of the
/// one page (in its pixels as shown).
struct Ask {
    pages: Vec<usize>,
    /// The person named them.
    named: bool,
    sharp: f64,
    part: Option<Part>,
    /// Drawn by Meccha itself: an office program takes many seconds.
    quick: bool,
}

struct Look {
    /// Number, name, picture.
    pages: Vec<(usize, String, RgbImage)>,
    count: Option<usize>,
    by: String,
    notes: Vec<String>,
}

fn office_kind(ext: &str) -> Option<Kind> {
    Some(match ext {
        "docx" | "docm" | "dotx" | "dotm" => Kind::Words,
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => Kind::Slides,
        "xlsx" | "xlsm" | "xltx" | "xltm" => Kind::Sheets,
        _ => return None,
    })
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Whether this is a file with pages to look at.
pub fn reads(path: &Path) -> bool {
    let ext = ext(path);
    ext == "pdf" || office_kind(&ext).is_some()
}

/// Read of such a file: its text, or its pages when they are asked for, or
/// when the one page asked for has no text.
pub async fn open(ctx: &ToolContext, path: &Path, input: &Value) -> ToolOutcome {
    let asked = input["look"].as_bool() == Some(true) || input["region"].is_object() || input["zoom"].is_number();
    if asked {
        return look(ctx, path, input, false).await.unwrap_or_else(ToolOutcome::err);
    }
    let text = super::fs_tools::read_file(ctx, input);
    let blank = text.image.is_none() && ext(path) == "pdf" && std::fs::read(path).is_ok_and(|b| readers::one_page_without_text(path, &b, input));
    if !blank {
        return text;
    }
    match look(ctx, path, input, false).await {
        Ok(seen) => ToolOutcome { output: format!("This page has no text layer (a scan?), so it is shown. {}", seen.output), ..seen },
        Err(why) => ToolOutcome { output: format!("{}\n(Its picture could not be made: {why})", text.output), ..text },
    }
}

/// A file the work just made, as fast as it can be shown.
pub async fn made(ctx: &ToolContext, path: &Path, web: bool) -> Result<ToolOutcome, String> {
    if !web {
        return look(ctx, path, &json!({}), true).await;
    }
    let (picture, about) = drawing(|inst, place| async move {
        let page = inst.new_page_in(place.as_deref(), None).await.map_err(|e| e.to_string())?;
        let done = web_page(&page, path).await;
        let _ = page.close().await;
        done
    })
    .await?;
    let shown = super::fs_tools::rel_display(&ctx.cwd, path);
    readers::image_outcome(ctx, path, &picture, &format!("{shown}, opened in a browser {WIDE} pixels wide{about}"), None, None).ok_or_else(|| "its picture could not be packed".into())
}

/// The window a page is opened in, and how much of a long one is shown.
const WIDE: u32 = 1280;
const HIGH: u32 = 800;
const LONG: f64 = 2400.0;

/// A page of the web from the disk: its picture, and what can be said for
/// certain about it.
async fn web_page(page: &Page, path: &Path) -> Result<(Vec<u8>, String), String> {
    let err = |e: crate::browser::BrowserError| e.to_string();
    let url = url::Url::from_file_path(path.canonicalize().map_err(|e| e.to_string())?).map_err(|_| "its path has no address")?;
    screen(page, WIDE, HIGH, 1.0).await?;
    // One in the background would stand still.
    page.send("Emulation.setFocusEmulationEnabled", json!({"enabled": true})).await.map_err(err)?;
    let mut events = page.subscribe(EventFilter::methods(["Runtime.exceptionThrown", "Network.requestWillBeSent", "Network.loadingFailed"]));
    page.send("Runtime.enable", json!({})).await.map_err(err)?;
    page.send("Network.enable", json!({})).await.map_err(err)?;
    page.send_timeout("Page.navigate", json!({"url": url.as_str()}), Duration::from_secs(20)).await.map_err(err)?;
    let long = || EvalOptions { timeout: Some(Duration::from_secs(20)), ..EvalOptions::default() };
    let ready = "new Promise(done => { const go = () => Promise.race([document.fonts.ready, new Promise(r => setTimeout(r, 3000))]).then(() => setTimeout(done, 400, 1)); document.readyState === 'complete' ? go() : addEventListener('load', go); setTimeout(done, 12000, 0); })";
    let loaded = page.evaluate_with(ready, long()).await.map_err(err)? == json!(1);
    let size = page.evaluate_with("({w: document.documentElement.scrollWidth, h: Math.max(document.documentElement.scrollHeight, document.body ? document.body.scrollHeight : 0), empty: !document.body || !document.body.innerText.trim() && !document.body.querySelector('img,svg,canvas,video,iframe,input,button')})", long()).await.map_err(err)?;
    let (w, h) = (size["w"].as_f64().unwrap_or(0.0), size["h"].as_f64().unwrap_or(0.0));
    let tall = h.clamp(f64::from(HIGH), LONG);
    let clip = json!({"x": 0, "y": 0, "width": WIDE, "height": tall, "scale": 1});
    let (mut last, began) = (Vec::new(), Instant::now());
    loop {
        let now = picture(page, json!({"format": "png", "captureBeyondViewport": tall > f64::from(HIGH), "clip": clip})).await?;
        // One that moves never stays the same.
        let rests = now == last || began.elapsed() > Duration::from_secs(3);
        last = now;
        if rests {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let (mut wrong, mut away, mut asked, mut gone) = (Vec::<String>::new(), Vec::<String>::new(), std::collections::HashMap::<String, String>::new(), Vec::<String>::new());
    let add = |list: &mut Vec<String>, what: String| if !list.contains(&what) { list.push(what) };
    while let Some(e) = events.try_recv() {
        match e.method.as_str() {
            "Runtime.exceptionThrown" => {
                let d = &e.params["exceptionDetails"];
                let text = d["exception"]["description"].as_str().or(d["text"].as_str()).unwrap_or("an error").lines().next().unwrap_or("").chars().take(200).collect::<String>();
                let file = d["url"].as_str().and_then(|u| u.rsplit('/').next()).unwrap_or("");
                add(&mut wrong, format!("{text} ({file}:{})", d["lineNumber"].as_u64().unwrap_or(0) + 1));
            }
            "Network.requestWillBeSent" => {
                let to = e.params["request"]["url"].as_str().unwrap_or("");
                asked.insert(e.params["requestId"].as_str().unwrap_or("").into(), to.into());
                if let Some(host) = url::Url::parse(to).ok().filter(|u| matches!(u.scheme(), "http" | "https" | "ws" | "wss")).and_then(|u| u.host_str().map(str::to_string)) {
                    add(&mut away, host);
                }
            }
            _ => {
                if let Some(to) = e.params["requestId"].as_str().and_then(|id| asked.get(id)).filter(|_| e.params["canceled"] != true) {
                    let short = if let Some(p) = to.strip_prefix("file://") { p.rsplit('/').next().unwrap_or(p).to_string() } else { to.chars().take(120).collect() };
                    add(&mut gone, short);
                }
            }
        }
    }
    let some = |list: &[String]| format!("{}{}", list.iter().take(5).cloned().collect::<Vec<_>>().join("; "), if list.len() > 5 { format!("; and {} more", list.len() - 5) } else { String::new() });
    let mut about = if h > tall { format!(": the first {tall:.0} of {h:.0} pixels") } else { String::new() };
    let mut say = |what: String| about.push_str(&format!(". {what}"));
    if !loaded {
        say("It had not finished loading after 12 s".into());
    }
    if size["empty"] == true {
        say("Nothing is on it".into());
    }
    if w > f64::from(WIDE) + 1.0 {
        say(format!("Its content is {w:.0} pixels wide, so it scrolls sideways"));
    }
    if !wrong.is_empty() {
        say(format!("Errors nothing catches: {}", some(&wrong)));
    }
    if !gone.is_empty() {
        say(format!("Could not be loaded: {}", some(&gone)));
    }
    if !away.is_empty() {
        say(format!("It needs the internet for: {}", some(&away)));
    }
    Ok((last, about))
}

async fn look(ctx: &ToolContext, path: &Path, input: &Value, quick: bool) -> Result<ToolOutcome, String> {
    let shown = super::fs_tools::rel_display(&ctx.cwd, path);
    let bytes = std::fs::read(path).map_err(|e| format!("{shown}: {e}"))?;
    let kind = office_kind(&ext(path)).filter(|_| !bytes.starts_with(b"%PDF-"));
    let spec = input["pages"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let sheet = input["sheet"].as_str().map(str::to_string).or_else(|| input["sheet"].as_u64().map(|n| n.to_string())).filter(|s| !s.trim().is_empty() && kind == Some(Kind::Sheets));
    let number = |v: &Value| v.as_f64().filter(|n| n.is_finite());
    let part = input["region"].as_object().map(|r| {
        let at = |k: &str| r.get(k).and_then(number).unwrap_or(0.0).max(0.0);
        let far = |k: &str| Some(at(k)).filter(|v| *v >= 1.0).unwrap_or(f64::from(SIDE));
        (at("x"), at("y"), far("width"), far("height"))
    });
    let zoom = number(&input["zoom"]);
    let sharp = match (part, zoom) {
        (Some(p), None) => f64::from(SIDE) / p.2.max(p.3),
        (Some(_), Some(z)) => z,
        _ => 1.0,
    };
    let mut ask = Ask { pages: Vec::new(), named: spec.is_some(), sharp: sharp.clamp(1.0, SHARPEST), part, quick };
    let found = match kind {
        None if !bytes.starts_with(b"%PDF-") => return Err(format!("{shown} is not a PDF inside")),
        None => {
            let count = readers::pdf_pages(path, &bytes);
            ask.pages = numbers(spec, count, part.is_some())?;
            let (pages, all, by) = pdf(ctx, path, &ask).await.map_err(|e| format!("{shown}: {e}"))?;
            // The browser marks what can be filled in; the file does not.
            let tinted = by == "the browser" && std::fs::read(path).is_ok_and(|b| b.windows(9).any(|w| w == b"/AcroForm"));
            let notes = if tinted { vec!["the pale blue on the fields of the form, and the paler writing in them, come from the browser, not from the file".to_string()] } else { Vec::new() };
            Look { pages, count: all.or(count), by, notes }
        }
        Some(kind) => from_office(ctx, &bytes, &ext(path), kind, sheet.as_deref(), spec, &mut ask).await.map_err(|e| format!("{shown}: {e}"))?,
    };
    if found.pages.is_empty() {
        return Err(match found.count {
            Some(n) => format!("{shown} has {n} page(s); none of those asked for."),
            None => format!("{shown}: no page could be drawn."),
        });
    }
    ctx.state.read_files.lock().unwrap().insert(path.to_path_buf());
    let source = super::fs_tools::rel_display(&ctx.cwd, path);
    let unit = if kind == Some(Kind::Slides) { "slide" } else { "page" };
    let of = found.count.map(|n| format!(" of {n}")).unwrap_or_default();
    let mut notes = found.notes;
    let mut about = if let [(n, name, one)] = &found.pages[..] {
        let name = if name.is_empty() { String::new() } else { format!(" ({name})") };
        match ask.part {
            Some((x, y, w, h)) => format!("{shown}, {unit} {n}{of}{name}, drawn by {}: the part at x={x:.0} y={y:.0}, {w:.0}x{h:.0}, drawn {:.1} times as large", found.by, ask.sharp),
            None => {
                notes.push(format!("region (in these pixels) draws a part of the {unit} larger and sharper"));
                format!("{shown}, {unit} {n}{of}{name}, drawn by {}: {}x{} pixels", found.by, one.width(), one.height())
            }
        }
    } else {
        let list = ranges(&found.pages.iter().map(|p| p.0).collect::<Vec<_>>());
        notes.push(format!("pages=\"N\" shows one {unit} large"));
        let left = found.count.filter(|n| !ask.named && *n > found.pages.len()).map(|n| format!(" (pages=\"{}-{}\" shows the next)", found.pages.len() + 1, n.min(found.pages.len() + AT_ONCE))).unwrap_or_default();
        let names = found.pages.iter().filter(|p| !p.1.is_empty()).map(|p| format!("{} {}", p.0, p.1)).collect::<Vec<_>>();
        if !names.is_empty() {
            notes.push(format!("shown are {}", names.join("; ")));
        }
        format!("{shown}: {unit}s {list}{of} on one sheet, each with its number{left}, drawn by {}", found.by)
    };
    if !notes.is_empty() {
        about = format!("{about}. {}", notes.join(". "));
    }
    let zoom = zoom.filter(|z| *z < 1.0 && ask.part.is_none());
    let pages = found.pages;
    let png = tokio::task::spawn_blocking(move || {
        let one = if pages.len() == 1 { pages.into_iter().next().map(|p| p.2).unwrap_or_default() } else { side_by_side(&pages) };
        png(&one)
    })
    .await
    .map_err(|e| e.to_string())??;
    readers::image_outcome(ctx, path, &png, &about, None, zoom).ok_or_else(|| format!("{source}: its picture could not be packed"))
}

/// The pages meant; without a word on it the first ones, or the first alone
/// where a part of it is asked for.
fn numbers(spec: Option<&str>, count: Option<usize>, one: bool) -> Result<Vec<usize>, String> {
    let pages = match spec {
        Some(spec) => readers::parse_ranges(spec, count.unwrap_or(MANY)).map_err(|e| format!("pages: {e}"))?,
        None if one => vec![1],
        None => (1..=count.unwrap_or(1).min(AT_ONCE)).collect(),
    };
    if one && pages.len() > 1 {
        return Err("region is for one page: name it with pages=\"N\"".into());
    }
    Ok(pages)
}

fn ranges(pages: &[usize]) -> String {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &n in pages {
        match out.last_mut() {
            Some(last) if last.1 + 1 == n => last.1 = n,
            _ => out.push((n, n)),
        }
    }
    out.iter().map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(", ")
}

/// PDFs an office program made in this session: opening the program again
/// for the next page takes seconds.
static MADE: Mutex<Vec<(u64, &'static str, Arc<Vec<u8>>)>> = Mutex::new(Vec::new());

async fn from_office(ctx: &ToolContext, bytes: &[u8], ext: &str, kind: Kind, sheet: Option<&str>, spec: Option<&str>, ask: &mut Ask) -> Result<Look, String> {
    let zip = Zip::parse(bytes).map_err(|e| if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) { "it is locked with a password, or in the format of before 2007".to_string() } else { format!("it cannot be opened: {e}") })?;
    let one = ask.part.is_some();
    let count = (kind == Kind::Slides).then(|| slides::list(&zip).len());
    if let Some(count) = count {
        ask.pages = numbers(spec, Some(count), one)?;
    }
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (bytes, sheet).hash(&mut h);
        h.finish()
    };
    let known = MADE.lock().unwrap().iter().find(|m| m.0 == key).map(|m| (m.1, m.2.clone()));
    let mut notes = Vec::new();
    let drawn = match known {
        Some((by, pdf)) => Some((by, Err(pdf))),
        None if ask.quick => None,
        None => match office::draw(bytes, ext, kind, sheet, &ask.pages, (f64::from(SIDE) * ask.sharp) as u32, &ctx.session_dir).await {
            Ok(Some(office::True { by, drawn: Drawn::Slides(pages) })) => Some((by, Ok(pages))),
            Ok(Some(office::True { by, drawn: Drawn::Pdf(pdf) })) => {
                let pdf = Arc::new(pdf);
                let mut made = MADE.lock().unwrap();
                made.push((key, by, pdf.clone()));
                if made.len() > 3 {
                    made.remove(0);
                }
                Some((by, Err(pdf)))
            }
            Ok(None) => None,
            Err(why) => {
                notes.push(why);
                None
            }
        },
    };
    match drawn {
        Some((by, Ok(slides))) => {
            let mut pages = Vec::new();
            for (n, picture) in slides {
                pages.push((n, String::new(), cut(open_picture(&picture)?, ask)));
            }
            return Ok(Look { pages, count, by: by.into(), notes });
        }
        Some((by, Err(made))) => {
            let folder = Folder::new(&ctx.session_dir)?;
            let file = folder.0.join("made.pdf");
            std::fs::write(&file, made.as_slice()).map_err(|e| e.to_string())?;
            let count = readers::pdf_pages(&file, &made).or(count);
            if kind != Kind::Slides {
                ask.pages = numbers(spec, count, one)?;
            }
            match pdf(ctx, &file, ask).await {
                Ok((pages, all, _)) => return Ok(Look { pages, count: all.or(count), by: by.into(), notes }),
                Err(why) => notes.push(format!("the pages {by} made could not be shown: {why}")),
            }
        }
        None => {}
    }
    let (drawing, count, names) = own(&zip, kind, sheet, spec, count, ask)?;
    let (pages, all, [fonts, wrong]) = html(&drawing.html, ask).await?;
    let pages: Vec<(usize, String, RgbImage)> = pages.into_iter().map(|(n, name, p)| names.get(n.wrapping_sub(1)).map(|real| (*real, name.clone(), p.clone())).unwrap_or((n, name, p))).collect();
    let program = match kind {
        Kind::Words => "Word",
        Kind::Slides => "PowerPoint",
        Kind::Sheets => "Excel",
    };
    let why = if ask.quick { format!("not drawn by {program}") } else { format!("no {program} here") };
    notes.push(match kind {
        Kind::Words => format!("{why}: this is close to it, but lines and pages can end elsewhere"),
        Kind::Slides => format!("{why}: this is close to it, but lines can end elsewhere"),
        Kind::Sheets => "this is the sheet as on a screen, not as printed".into(),
    });
    if !wrong.is_empty() {
        notes.push(format!("look at: {}{}", wrong.iter().take(8).cloned().collect::<Vec<_>>().join("; "), if wrong.len() > 8 { format!("; and {} more", wrong.len() - 8) } else { String::new() }));
    }
    if !drawing.missing.is_empty() {
        notes.push(format!("not shown as it is: {}", drawing.missing.join(", ")));
    }
    if !fonts.is_empty() {
        notes.push(format!("fonts this machine lacks, with a similar one in their place: {}", fonts.join(", ")));
    }
    Ok(Look { pages, count: count.or(Some(all)), by: "Meccha from the file".into(), notes })
}

/// Meccha's own drawing: with the number of pages where it is known before,
/// and the real numbers of pages that are counted anew in it.
fn own(zip: &Zip, kind: Kind, sheet: Option<&str>, spec: Option<&str>, count: Option<usize>, ask: &mut Ask) -> Result<(Drawing, Option<usize>, Vec<usize>), String> {
    let one = ask.part.is_some();
    match kind {
        Kind::Slides => Ok((slides::draw(zip, &ask.pages)?, count, Vec::new())),
        Kind::Words => {
            ask.pages = match spec {
                None if !one => (1..=AT_ONCE).collect(),
                _ => numbers(spec, None, one)?,
            };
            Ok((docs::draw(zip)?, None, Vec::new()))
        }
        Kind::Sheets => {
            let book = Book::open(zip)?;
            let chosen = match sheet {
                None => None,
                Some(want) => {
                    let want = want.trim();
                    let by_name = book.sheets.iter().position(|s| s.name.eq_ignore_ascii_case(want));
                    let by_number = want.parse::<usize>().ok().filter(|n| (1..=book.sheets.len()).contains(n)).map(|n| n - 1);
                    Some(by_name.or(by_number).ok_or_else(|| format!("no sheet '{want}'. Sheets: {}", book.sheets.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", ")))?)
                }
            };
            let all: Vec<(usize, usize)> = book.sheets.iter().enumerate().filter(|(i, s)| chosen.map_or(!s.hidden, |c| c == *i)).flat_map(|(i, s)| (0..s.pages.len()).map(move |p| (i, p))).collect();
            let real = numbers(spec, Some(all.len()), one)?;
            let wanted: Vec<(usize, usize)> = real.iter().filter_map(|n| all.get(n - 1).copied()).collect();
            ask.pages = (1..=wanted.len()).collect();
            Ok((book.draw(&wanted), Some(all.len()), real))
        }
    }
}

// ───────────────────────────── The browser ─────────────────────────────

/// The browser pages are drawn in, and when it was last wanted.
static OPEN: tokio::sync::Mutex<Option<(Arc<BrowserInstance>, Instant)>> = tokio::sync::Mutex::const_new(None);
/// How long it waits for the next look.
const STAYS: Duration = Duration::from_secs(60);

/// A browser to draw in, and the place in it: its own, or one apart from all
/// else in the one that is open where there is no memory for another.
async fn drawer() -> Result<(Arc<BrowserInstance>, Option<String>), String> {
    let mut open = OPEN.lock().await;
    if let Some((inst, used)) = open.as_mut().filter(|(i, _)| i.is_alive()) {
        *used = Instant::now();
        return Ok((inst.clone(), None));
    }
    if crate::browser::launch::room_for_another().is_err() {
        if let Some(inst) = super::browser::one_open() {
            let place = inst.new_place().await.map_err(|e| e.to_string())?;
            return Ok((inst, Some(place)));
        }
    }
    let inst = BrowserInstance::launch(&super::browser::for_drawing(), Vec::new()).await.map_err(|e| format!("the browser it is drawn in did not open: {e}"))?;
    *open = Some((inst.clone(), Instant::now()));
    tokio::spawn(async {
        loop {
            tokio::time::sleep(STAYS / 4).await;
            let mut open = OPEN.lock().await;
            match open.as_ref() {
                Some((inst, used)) if inst.is_alive() && used.elapsed() < STAYS => {}
                _ => {
                    if let Some((inst, _)) = open.take() {
                        let _ = inst.shutdown().await;
                    }
                    return;
                }
            }
        }
    });
    Ok((inst, None))
}

/// Draw in tabs that are closed afterwards.
async fn drawing<T, F>(work: impl FnOnce(Arc<BrowserInstance>, Option<String>) -> F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let (inst, place) = drawer().await?;
    let done = work(inst.clone(), place.clone()).await;
    if let Some(place) = place {
        inst.close_place(&place).await;
    }
    if let Some((_, used)) = OPEN.lock().await.as_mut() {
        *used = Instant::now();
    }
    done
}

async fn screen(page: &Page, w: u32, h: u32, sharp: f64) -> Result<(), String> {
    page.send("Emulation.setDeviceMetricsOverride", json!({"width": w, "height": h, "deviceScaleFactor": sharp, "mobile": false})).await.map(drop).map_err(|e| e.to_string())
}

async fn picture(page: &Page, params: Value) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    let taken = page.send_timeout("Page.captureScreenshot", params, Duration::from_secs(60)).await.map_err(|e| e.to_string())?;
    base64::engine::general_purpose::STANDARD.decode(taken["data"].as_str().unwrap_or("")).map_err(|e| e.to_string())
}

/// Pages of a drawing: number, name and picture; how many there are, and the
/// fonts this machine lacks and what stands where it cannot be read.
#[allow(clippy::type_complexity)]
async fn html(html: &str, ask: &Ask) -> Result<(Vec<(usize, String, RgbImage)>, usize, [Vec<String>; 2]), String> {
    drawing(|inst, place| async move {
        let page = inst.new_page_in(place.as_deref(), None).await.map_err(|e| e.to_string())?;
        let done = on_page(&page, html, ask).await;
        let _ = page.close().await;
        done
    })
    .await
}

#[allow(clippy::type_complexity)]
async fn on_page(page: &Page, html: &str, ask: &Ask) -> Result<(Vec<(usize, String, RgbImage)>, usize, [Vec<String>; 2]), String> {
    let err = |e: crate::browser::BrowserError| e.to_string();
    screen(page, 1400, 1000, 1.0).await?;
    let tree = page.send("Page.getFrameTree", json!({})).await.map_err(err)?;
    page.send_timeout("Page.setDocumentContent", json!({"frameId": tree["frameTree"]["frame"]["id"], "html": html}), Duration::from_secs(120)).await.map_err(err)?;
    let long = || EvalOptions { timeout: Some(Duration::from_secs(120)), ..EvalOptions::default() };
    page.evaluate_with("Promise.all([document.fonts.ready, ...[...document.images].map(i => i.decode().catch(() => 0))]).then(() => 1)", long()).await.map_err(err)?;
    let laid = page.evaluate_with(&format!("({})({})", meccha_office::LAYOUT, json!(ask.pages)), long()).await.map_err(err)?;
    let mut out = Vec::new();
    for p in laid["pages"].as_array().into_iter().flatten() {
        let at = |k: &str| p[k].as_f64().unwrap_or(0.0);
        let (x, y, w, h) = (at("x"), at("y"), at("w"), at("h"));
        if w < 1.0 || h < 1.0 {
            continue;
        }
        let scale = f64::from(SIDE) / w.max(h);
        let clip = match ask.part {
            None => json!({"x": x, "y": y, "width": w, "height": h, "scale": scale}),
            Some((px, py, pw, ph)) => {
                let (px, py) = ((px / scale).min(w - 1.0), (py / scale).min(h - 1.0));
                json!({"x": x + px, "y": y + py, "width": (pw / scale).min(w - px), "height": (ph / scale).min(h - py), "scale": scale * ask.sharp})
            }
        };
        let taken = picture(page, json!({"format": "png", "captureBeyondViewport": true, "clip": clip})).await?;
        out.push((at("n") as usize, p["name"].as_str().unwrap_or("").to_string(), open_picture(&taken)?));
    }
    let list = |k: &str| laid[k].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect::<Vec<_>>();
    Ok((out, laid["count"].as_u64().unwrap_or(0) as usize, [list("fonts"), list("wrong")]))
}

/// Pages of a PDF, how many it has where the one who drew them told, and who
/// that was.
#[allow(clippy::type_complexity)]
async fn pdf(ctx: &ToolContext, path: &Path, ask: &Ask) -> Result<(Vec<(usize, String, RgbImage)>, Option<usize>, String), String> {
    if super::sandbox::which("pdftoppm").is_some() {
        let (file, pages, side, part, sharp) = (path.to_path_buf(), ask.pages.clone(), (f64::from(SIDE) * ask.sharp) as u32, ask.part, ask.sharp);
        let drawn = tokio::task::spawn_blocking(move || {
            pages.iter().map(|n| Some((*n, String::new(), open_picture(&readers::render_page(&file, *n, side, part.map(|(x, y, w, h)| [x, y, w, h].map(|v| (v * sharp) as u32)))?).ok()?))).collect::<Option<Vec<_>>>()
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Some(pages) = drawn {
            return Ok((pages, None, "poppler".into()));
        }
    }
    // The browser takes a file for a PDF by its name.
    let named;
    let _folder;
    let file = if ext(path) == "pdf" {
        path
    } else {
        let folder = Folder::new(&ctx.session_dir)?;
        named = folder.0.join("file.pdf");
        std::fs::copy(path, &named).map_err(|e| e.to_string())?;
        _folder = folder;
        &named
    };
    let url = url::Url::from_file_path(file.canonicalize().map_err(|e| e.to_string())?).map_err(|_| "its path has no address")?;
    let _turn = VIEWING.lock().await;
    let pages = drawing(|inst, place| async move {
        let page = inst.new_page_in(place.as_deref(), None).await.map_err(|e| e.to_string())?;
        let done = pdf_pages(&page, url.as_str(), ask).await;
        let _ = page.close().await;
        done
    })
    .await?;
    let all = pages.first().map(|p| p.2);
    Ok((pages.into_iter().map(|(n, p, _)| (n, String::new(), p)).collect(), all, "the browser".into()))
}

/// The viewer paints only in the tab in front: one file at a time, in one
/// tab, which turns the pages (a second each; a tab for each takes ten).
static VIEWING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Asks the browser's PDF viewer for a part of a page, and where on the
/// screen it lies once it is `there`; also how many pages there are.
const VIEWER: &str = include_str!("viewer.js");

/// Pages in the browser's own viewer. A page appears some time after the
/// viewer, and at first it may be the one before.
async fn pdf_pages(page: &Page, url: &str, ask: &Ask) -> Result<Vec<(usize, RgbImage, usize)>, String> {
    screen(page, SIDE, SIDE, 1.0).await?;
    let first = ask.pages.first().copied().unwrap_or(1);
    page.send_timeout("Page.navigate", json!({"url": format!("{url}#page={first}&toolbar=0&navpanes=0&view=Fit")}), Duration::from_secs(60)).await.map_err(|e| e.to_string())?;
    let (mut out, mut before) = (Vec::new(), Vec::new());
    for &n in &ask.pages {
        let (seen, all) = pdf_page(page, n, ask, &mut before).await?;
        out.push((n, seen, all));
    }
    Ok(out)
}

/// One of them, with `before` the picture of the one before.
async fn pdf_page(page: &Page, n: usize, ask: &Ask, before: &mut Vec<u8>) -> Result<(RgbImage, usize), String> {
    let part = ask.part.map_or(json!([0, 0, 1e6, 1e6, 1]), |(x, y, w, h)| json!([x, y, w, h, ask.sharp]));
    let (began, mut there, mut last) = (Instant::now(), None, Vec::new());
    let mut why = "the browser's viewer did not open it";
    while began.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let Some(says) = viewer(page, n, &part).await else { continue };
        let number = |k: &str| says[k].as_f64().unwrap_or(0.0);
        if says["asks"] == true {
            return Err("it is locked with a password".into());
        }
        if says["state"] == "failed" {
            return Err("the browser's viewer cannot open it; it may be damaged".into());
        }
        let all = number("all") as usize;
        if says["state"] != "success" || all == 0 {
            continue;
        }
        if n > all {
            return Err(format!("it has {all} page(s), no page {n}"));
        }
        why = "its page did not come to rest";
        if says["there"] != true || number("w") < 1.0 || number("h") < 1.0 {
            continue;
        }
        let since = *there.get_or_insert_with(Instant::now);
        page.send("Page.bringToFront", json!({})).await.map_err(|e| e.to_string())?;
        // It is drawn coarse first, then sharp; plain until then.
        let clip = json!({"x": number("x"), "y": number("y"), "width": number("w"), "height": number("h"), "scale": 1});
        let now = picture(page, json!({"format": "png", "clip": clip})).await?;
        if now == last && (now != *before || since.elapsed() > Duration::from_secs(2)) {
            let seen = open_picture(&now)?;
            let one = *seen.get_pixel(0, 0);
            let patience = if one.0 == [255; 3] { 4 } else { 20 };
            if since.elapsed() > Duration::from_secs(patience) || seen.pixels().any(|p| *p != one) {
                *before = now;
                return Ok((seen, all));
            }
        }
        last = now;
    }
    Err(why.into())
}

/// The viewer lives in a frame of the page.
async fn viewer(page: &Page, n: usize, part: &Value) -> Option<Value> {
    let inst = page.instance();
    let frames = inst.targets().into_iter().filter(|t| t.kind == "iframe" && t.parent_session_id.as_deref() == Some(page.session_id()));
    for frame in frames.filter_map(|t| t.session_id) {
        let asked = json!({"expression": format!("{}({}, {part})", VIEWER.trim(), n - 1), "returnByValue": true});
        if let Ok(r) = inst.cdp().send("Runtime.evaluate", asked, Some(&frame)).await {
            if r["result"]["value"].is_object() {
                return Some(r["result"]["value"].clone());
            }
        }
    }
    None
}

// ───────────────────────────── Pictures ─────────────────────────────

fn open_picture(bytes: &[u8]) -> Result<RgbImage, String> {
    image::load_from_memory(bytes).map(|p| p.to_rgb8()).map_err(|e| e.to_string())
}

/// The part asked for, of a page drawn that much sharper.
fn cut(page: RgbImage, ask: &Ask) -> RgbImage {
    let Some((x, y, w, h)) = ask.part else { return page };
    let [x, y, w, h] = [x, y, w, h].map(|v| (v * ask.sharp) as u32);
    let (x, y) = (x.min(page.width() - 1), y.min(page.height() - 1));
    image::imageops::crop_imm(&page, x, y, w.clamp(1, page.width() - x), h.clamp(1, page.height() - y)).to_image()
}

fn png(picture: &RgbImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Png).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Pages in rows, as large as one picture has room for, each with its number.
fn side_by_side(pages: &[(usize, String, RgbImage)]) -> RgbImage {
    const GAP: u32 = 10;
    let most = super::fs_tools::MAX_IMAGE_SIDE;
    let (w, h) = pages.iter().fold((1, 1), |(w, h), p| (w.max(p.2.width()), h.max(p.2.height())));
    let n = pages.len() as u32;
    let fit = |columns: u32| {
        let rows = n.div_ceil(columns);
        let room = |count: u32| f64::from(most.saturating_sub(GAP * (count + 1)) / count);
        (room(columns) / f64::from(w)).min(room(rows) / f64::from(h)).min(1.0)
    };
    let columns = (1..=n).max_by(|a, b| fit(*a).total_cmp(&fit(*b)).then(b.cmp(a))).unwrap_or(1);
    let scale = fit(columns);
    let cell = |v: u32| ((f64::from(v) * scale) as u32).max(1);
    let (cw, ch) = (cell(w), cell(h));
    let mut out = RgbImage::from_pixel(GAP + columns * (cw + GAP), GAP + n.div_ceil(columns) * (ch + GAP), image::Rgb([120, 120, 120]));
    for (i, (number, _, page)) in pages.iter().enumerate() {
        let (x, y) = (GAP + (i as u32 % columns) * (cw + GAP), GAP + (i as u32 / columns) * (ch + GAP));
        let small = image::imageops::resize(page, cell(page.width()), cell(page.height()), image::imageops::FilterType::Triangle);
        image::imageops::replace(&mut out, &small, i64::from(x), i64::from(y));
        meccha_paint::number(&mut out, *number, x, y);
    }
    out
}

/// The drawing browser goes with the test that opened it: one at a time.
#[cfg(test)]
pub(crate) static DRAWS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
pub(crate) async fn close() {
    if let Some((inst, _)) = OPEN.lock().await.take() {
        let _ = inst.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_lie_side_by_side_as_large_as_there_is_room() {
        let page = |n: usize, w, h| (n, String::new(), RgbImage::from_pixel(w, h, image::Rgb([255, 255, 255])));
        let slides: Vec<_> = (1..=4).map(|n| page(n, 1600, 900)).collect();
        let sheet = side_by_side(&slides);
        assert!(sheet.width() <= 2048 && sheet.width() > 1900 && sheet.height() > 1000, "{:?}", sheet.dimensions());
        let tall = side_by_side(&(1..=3).map(|n| page(n, 1131, 1600)).collect::<Vec<_>>());
        // Two rows of two show three upright pages larger than one row of three.
        assert!(tall.height() <= 2048 && tall.height() > 1900 && tall.width() > 1400, "{:?}", tall.dimensions());
        assert_eq!(ranges(&[1, 2, 3, 7, 9, 10]), "1-3, 7, 9-10");
    }

    #[test]
    fn a_part_of_a_page_is_of_one_page() {
        assert_eq!(numbers(None, Some(30), false).unwrap(), (1..=9).collect::<Vec<_>>());
        assert_eq!(numbers(None, Some(30), true).unwrap(), [1]);
        assert_eq!(numbers(Some("12-14"), Some(30), false).unwrap(), [12, 13, 14]);
        assert!(numbers(Some("1-3"), Some(30), true).unwrap_err().contains("one page"));
        assert!(numbers(Some("31"), Some(30), false).is_err());
    }

    async fn read(dir: &Path, name: &str, bytes: &[u8], mut input: Value) -> (String, RgbImage) {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        input["file_path"] = json!(path);
        let ctx = crate::tools::tests::test_context(dir);
        let out = open(&ctx, &path, &input).await;
        let Some(crate::provider::Block::Image { data, .. }) = &out.image else { panic!("{}", out.output) };
        let seen = open_picture(&crate::tools::picture::decoded(data).unwrap()).unwrap();
        (out.output, seen)
    }

    fn near(p: &RgbImage, x: f64, y: f64, color: [u8; 3]) -> bool {
        let at = p.get_pixel((f64::from(p.width()) * x) as u32, (f64::from(p.height()) * y) as u32);
        at.0.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 40)
    }

    fn presentation() -> Vec<u8> {
        let rels = |list: &str| format!("<Relationships>{list}</Relationships>");
        let rel = |id: &str, kind: &str, to: &str| format!("<Relationship Id=\"{id}\" Type=\"http://x/relationships/{kind}\" Target=\"{to}\"/>");
        let slide = |color: &str| {
            format!("<p:sld><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"box\"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"3048000\" y=\"1714500\"/><a:ext cx=\"6096000\" cy=\"3429000\"/></a:xfrm><a:prstGeom prst=\"rect\"/><a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill></p:spPr></p:sp></p:spTree></p:cSld></p:sld>")
        };
        crate::tools::readers::tests::zip_of(&[
            ("ppt/presentation.xml", "<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"rId1\"/><p:sldId id=\"257\" r:id=\"rId2\"/></p:sldIdLst><p:sldSz cx=\"12192000\" cy=\"6858000\"/></p:presentation>"),
            ("ppt/_rels/presentation.xml.rels", &rels(&(rel("rId1", "slide", "slides/slide1.xml") + &rel("rId2", "slide", "slides/slide2.xml")))),
            ("ppt/slides/slide1.xml", &slide("CC0000")),
            ("ppt/slides/slide2.xml", &slide("0000CC")),
        ])
    }

    /// A cover that holds only what is placed on it and ends the page, and a
    /// title that begins one of its own: two pages, none empty.
    fn report() -> Vec<u8> {
        let share = |axis: &str| format!("<mc:AlternateContent><mc:Choice Requires=\"wp14\"><wp:position{axis} relativeFrom=\"page\"><wp14:pctPos{axis}Offset>50000</wp14:pctPos{axis}Offset></wp:position{axis}></mc:Choice><mc:Fallback><wp:position{axis} relativeFrom=\"page\"><wp:posOffset>0</wp:posOffset></wp:position{axis}></mc:Fallback></mc:AlternateContent>");
        let boxed = |color: &str, w: u32, h: u32, place: &str| format!("<w:r><w:drawing><wp:anchor behindDoc=\"0\">{place}<wp:extent cx=\"{}\" cy=\"{}\"/><wp:wrapTopAndBottom/><a:graphic><a:graphicData><wps:wsp><wps:spPr><a:prstGeom prst=\"rect\"/><a:solidFill><a:srgbClr val=\"{color}\"/></a:solidFill></wps:spPr></wps:wsp></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r>", w * 9525, h * 9525);
        let margin = "<wp:positionH relativeFrom=\"margin\"><wp:align>left</wp:align></wp:positionH><wp:positionV relativeFrom=\"margin\"><wp:align>top</wp:align></wp:positionV>";
        crate::tools::readers::tests::zip_of(&[(
            "word/document.xml",
            &format!(
                "<w:document><w:body><w:p>{}<w:r><w:br w:type=\"page\"/></w:r></w:p><w:p><w:pPr><w:pageBreakBefore/><w:shd w:fill=\"CC0000\"/></w:pPr>{}<w:r><w:rPr><w:sz w:val=\"96\"/></w:rPr><w:t>I</w:t></w:r></w:p><w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr></w:body></w:document>",
                boxed("0000CC", 96, 700, &(share("H") + &share("V"))),
                boxed("00AA00", 624, 200, margin),
            ),
        )])
    }

    /// A PDF of one page with a green field and no text.
    /// A PDF with a page of each size, a box of its color in the middle.
    fn sheets(sizes: &[(u32, u32)], colors: &[[u8; 3]]) -> Vec<u8> {
        let kids: Vec<String> = (0..sizes.len()).map(|k| format!("{} 0 R", 2 * k + 4)).collect();
        let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string(), format!("<</Type/Pages/Count {}/Kids[{}]>>", sizes.len(), kids.join(" "))];
        for ((w, h), c) in sizes.iter().zip(colors) {
            let [r, g, b] = c.map(|v| f64::from(v) / 255.0);
            let body = format!("{r:.3} {g:.3} {b:.3} rg {} {} {} {} re f", w / 4, h / 4, w / 2, h / 2);
            objects.push(format!("<</Length {}>>stream\n{body}\nendstream", body.len()));
            objects.push(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w} {h}]/Contents {} 0 R/Resources<<>>>>", objects.len()));
        }
        let (mut out, mut at) = ("%PDF-1.4\n".to_string(), Vec::new());
        for (n, object) in objects.iter().enumerate() {
            at.push(out.len());
            out.push_str(&format!("{} 0 obj{object}endobj\n", n + 1));
        }
        let table: String = at.iter().map(|a| format!("{a:010} 00000 n \n")).collect();
        let start = out.len();
        out.push_str(&format!("xref\n0 {0}\n0000000000 65535 f \n{table}trailer<</Size {0}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF", objects.len() + 1));
        out.into_bytes()
    }

    fn scan() -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut at = Vec::new();
        let draw = "0 0.6 0 rg 50 50 100 200 re f";
        for body in ["<</Type/Catalog/Pages 2 0 R>>".into(), "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(), "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 300]/Contents 4 0 R>>".into(), format!("<</Length {}>>stream\n{draw}\nendstream", draw.len())] {
            at.push(out.len());
            out.extend(format!("{} 0 obj{body}endobj\n", at.len()).bytes());
        }
        let xref = out.len();
        out.extend(b"xref\n0 5\n0000000000 65535 f \n");
        for a in at {
            out.extend(format!("{a:010} 00000 n \n").bytes());
        }
        out.extend(format!("trailer<</Size 5/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").bytes());
        out
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pages_are_shown_as_they_look() {
        let _turn = DRAWS.lock().await;
        if crate::browser::find_chrome(None).is_err() {
            eprintln!("SKIP: no Chrome");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let deck = presentation();
        let (said, seen) = read(dir.path(), "a.pptx", &deck, json!({"look": true, "pages": "2"})).await;
        assert!(said.contains("slide 2 of 2") && said.contains("1600x900") && said.contains("no PowerPoint here"), "{said}");
        assert!(near(&seen, 0.5, 0.5, [0, 0, 0xcc]) && near(&seen, 0.1, 0.1, [255, 255, 255]), "{said}");
        let (said, seen) = read(dir.path(), "a.pptx", &deck, json!({"look": true})).await;
        assert!(said.contains("slides 1-2 of 2 on one sheet"), "{said}");
        assert!((0..seen.height()).any(|y| near(&seen, 0.25, f64::from(y) / f64::from(seen.height()), [0xcc, 0, 0])) || near(&seen, 0.5, 0.25, [0xcc, 0, 0]), "{:?}", seen.dimensions());
        let (_, seen) = read(dir.path(), "a.pptx", &deck, json!({"pages": "1", "region": {"x": 380, "y": 210, "width": 40, "height": 30}})).await;
        assert!(near(&seen, 0.9, 0.9, [0xcc, 0, 0]) && near(&seen, 0.1, 0.1, [255, 255, 255]), "{:?}", seen.dimensions());

        let report = report();
        let (said, seen) = read(dir.path(), "a.docx", &report, json!({"look": true, "pages": std::env::var("MECCHA_TEST_PAGES").unwrap_or("1".into())})).await;
        assert!(said.contains("page 1 of 2") && near(&seen, 0.55, 0.55, [0, 0, 0xcc]) && near(&seen, 0.3, 0.55, [255, 255, 255]), "{said}");
        let (said, seen) = read(dir.path(), "a.docx", &report, json!({"look": true, "pages": "2"})).await;
        // The text is below what stands across the page.
        assert!(near(&seen, 0.6, 0.2, [0, 0xaa, 0]) && near(&seen, 0.6, 0.31, [0xcc, 0, 0]), "{said}");

        // A page without text is shown without being asked to.
        let (said, seen) = read(dir.path(), "scan.pdf", &scan(), json!({})).await;
        assert!(said.contains("no text layer") && seen.height() > seen.width(), "{said}");
        assert!(near(&seen, 0.5, 0.5, [0, 153, 0]) && near(&seen, 0.05, 0.05, [255, 255, 255]), "{said}");
        // A part of a page is that part: the corner of the box.
        let box_ = sheets(&[(600, 800)], &[[204, 26, 26]]);
        let (said, seen) = read(dir.path(), "box.pdf", &box_, json!({"pages": "1", "region": {"x": 200, "y": 300, "width": 200, "height": 200}})).await;
        assert!(near(&seen, 0.9, 0.9, [204, 26, 26]) && near(&seen, 0.1, 0.9, [255; 3]) && near(&seen, 0.9, 0.1, [255; 3]) && seen.width() >= 600, "{said} {:?}", seen.dimensions());
        // One that fills the window, near the end of the page.
        let (said, seen) = read(dir.path(), "box.pdf", &box_, json!({"pages": "1", "region": {"x": 700, "y": 1000, "width": 400, "height": 400}})).await;
        assert!(near(&seen, 0.2, 0.2, [204, 26, 26]) && near(&seen, 0.8, 0.2, [255; 3]) && near(&seen, 0.2, 0.8, [255; 3]) && seen.width() >= 1200, "{said} {:?}", seen.dimensions());
        // Pages of all sizes, two files at once: each whole and its own.
        let colors = [[204, 26, 26], [26, 153, 26], [26, 26, 204], [230, 179, 0]];
        let sizes = [(612, 792), (1200, 300), (200, 900), (300, 300)];
        let many = sheets(&sizes, &colors);
        let (a, b) = tokio::join!(read(dir.path(), "a.pdf", &many, json!({"look": true})), async {
            for (n, color) in colors.iter().enumerate().rev() {
                let (said, seen) = read(dir.path(), "b.pdf", &many, json!({"look": true, "pages": (n + 1).to_string()})).await;
                let (w, h) = (f64::from(sizes[n].0), f64::from(sizes[n].1));
                assert!(near(&seen, 0.5, 0.5, *color) && near(&seen, 0.02, 0.5, [255; 3]) && near(&seen, 0.5, 0.02, [255; 3]), "{said}");
                let (sw, sh) = (f64::from(seen.width()), f64::from(seen.height()));
                assert!((sw / sh / (w / h) - 1.0).abs() < 0.05 && sw.max(sh) > 1300.0, "{said}");
            }
        });
        let () = b;
        assert!(a.0.contains("pages 1-4 of 4") || a.0.contains("4 page"), "{}", a.0);
        for color in colors {
            assert!(a.1.pixels().any(|p| p.0.iter().zip(color).all(|(a, b)| a.abs_diff(b) < 12)), "{color:?} is missing: {}", a.0);
        }
        let (_, seen) = read(dir.path(), "scan.pdf", &scan(), json!({"region": {"x": 0, "y": 0, "width": 100, "height": 100}})).await;
        assert!(seen.width() == 400 && near(&seen, 0.5, 0.5, [255, 255, 255]), "{:?}", seen.dimensions());
        close().await;
    }

    /// Draws the first pages of every file in the folder `MECCHA_TEST_OFFICE`
    /// names, with the office programs of this machine, and puts the pictures
    /// into `drawn` in it; without it nothing is opened.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_files_of_a_folder_are_drawn() {
        let Some(folder) = std::env::var_os("MECCHA_TEST_OFFICE").map(std::path::PathBuf::from) else { return };
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        std::fs::create_dir_all(folder.join("drawn")).unwrap();
        for file in std::fs::read_dir(&folder).unwrap().flatten().filter(|f| f.path().is_file()) {
            let name = file.file_name().to_string_lossy().into_owned();
            let began = Instant::now();
            let (said, seen) = read(dir.path(), &name, &std::fs::read(file.path()).unwrap(), json!({"look": true, "pages": std::env::var("MECCHA_TEST_PAGES").unwrap_or("1".into())})).await;
            println!("{name}: {:?} in {:.1} s\n{said}\n", seen.dimensions(), began.elapsed().as_secs_f64());
            seen.save(folder.join("drawn").join(name.clone() + ".png")).unwrap();
            let by: &[&str] = if name.ends_with(".pdf") { &["by poppler", "by the browser"] } else { &["by PowerPoint", "by Word", "by Excel", "by LibreOffice"] };
            assert!(by.iter().any(|by| said.contains(by)), "{said}");
        }
    }
}
