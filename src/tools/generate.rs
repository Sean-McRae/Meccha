//! Generate: have a model or program built for one kind of making do that
//! part of the work. What it can direct is described by cards
//! (`crates/instrument`), so a new instrument needs no new code; this file
//! only finds, fetches, runs and shows.

use super::{ToolContext, ToolOutcome};
use crate::config::resolve_user_path;
use crate::provider::ToolDef;
use futures_util::future::BoxFuture;
use meccha_instrument::{self as instrument, Card, Machine};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Results shown together from one call.
const MANY: u64 = 9;

pub fn tool_def() -> ToolDef {
    ToolDef::new(
        "Generate",
        "Directs a model or program built for one kind of making (pictures and whatever else has a card here): it makes, you direct, choose and refine. For anything people look at or listen to, this usually gets closer to the real thing than writing coordinates or samples yourself. action list says what is ready here, what can be fetched, and how to use each well; set_up asks the person, once, whether to have one on this computer or to use a service; get fetches one (its size is told first); run makes: several at once with count, shown to you together and saved; finish turns a large drawing into a piece to use (backdrop gone, true size, few colors) and shows it beside the real ones. For an instrument that has no card, list also says how to write one.",
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "set_up", "get", "run", "finish"]},
                "name": {"type": "string", "description": "The instrument. With list: its full guide."},
                "input": {"type": "object", "description": "run: its fields, as list names them, for example {\"prompt\": \"…\"}."},
                "to": {"type": "string", "description": "run: the file to make. With count, a number is added to the name. Existing files are never replaced."},
                "count": {"type": "integer", "minimum": 1, "maximum": MANY, "description": "run: how many to make, each a different take. Default 1."},
                "file": {"type": "string", "description": "finish: the picture to finish; it is kept, and the finished one goes to to."},
                "finish": {"type": "object", "description": "With run (done on each result) or finish: cut takes the plain backdrop away, also between arms and body; width or height is the true size in pixels to bring it to; colors the most it may use. With run, the full-size drawing is kept beside it.", "properties": {"cut": {"type": "boolean"}, "width": {"type": "integer", "minimum": 1}, "height": {"type": "integer", "minimum": 1}, "colors": {"type": "integer", "minimum": 2, "maximum": 256}}},
                "seed": {"type": "integer", "minimum": 0, "description": "run: the same seed and input give the same result; a result's seed is told."}
            },
            "required": ["action"]
        }),
    )
}

fn machine() -> Machine {
    let wsl = cfg!(target_os = "linux") && std::fs::read_to_string("/proc/version").is_ok_and(|v| v.to_lowercase().contains("microsoft")) && Path::new("/mnt/c/Windows/System32/cmd.exe").exists();
    let memory_gb = meccha_sys::machine::memory().map(|m| m.total as f64 / 1_073_741_824.0);
    let graphics_gb = crate::envsnap::graphics(Instant::now() + std::time::Duration::from_secs(5)).and_then(|all| all.lines().filter_map(|l| l.rsplit(',').next()?.trim().split(' ').next()?.parse::<f64>().ok()).collect::<Vec<_>>().into_iter().reduce(f64::max)).map(|mb| mb / 1024.0);
    // On Apple's processors the graphics part uses the machine's memory.
    Machine { system: if wsl { "wsl" } else { std::env::consts::OS }.into(), processor: std::env::consts::ARCH.into(), memory_gb, graphics_gb }
}

fn cards_folder(ctx: &ToolContext) -> PathBuf {
    ctx.config_dir.join("instruments")
}

/// Every card: Meccha's, those of plugins, and the person's own, which win.
fn all_cards(config_dir: &Path) -> (Vec<Card>, Vec<String>) {
    let mut folders = crate::plugins::card_folders(config_dir);
    folders.push(config_dir.join("instruments"));
    instrument::load(&folders)
}

/// Where instruments are kept. Windows programs, used from Linux on
/// Windows, read their files many times faster from the Windows disk.
fn home(machine: &Machine, name: &str) -> PathBuf {
    if machine.system == "wsl" {
        let said = std::process::Command::new("/mnt/c/Windows/System32/cmd.exe").args(["/c", "echo %LOCALAPPDATA%"]).current_dir("/mnt/c").stderr(std::process::Stdio::null()).output().ok();
        let folder = said.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|p| p.contains(":\\")).and_then(|p| wslpath("-u", &p));
        if let Some(folder) = folder {
            return Path::new(&folder).join("meccha/instruments").join(name);
        }
    }
    if cfg!(windows) {
        // The same folder: what Linux on Windows fetched is here already.
        return dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("meccha/instruments").join(name);
    }
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("meccha/instruments").join(name)
}

fn wslpath(way: &str, path: &str) -> Option<String> {
    let out = std::process::Command::new("wslpath").args([way, path]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// What the person decided: keys of services, by host, and whether they
/// were asked and said not now.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Choices {
    #[serde(default)]
    keys: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    later: bool,
    /// The host and key of the provider in use.
    #[serde(skip)]
    provider: Option<(String, String)>,
}

fn choices_file(ctx: &ToolContext) -> PathBuf {
    ctx.config_dir.join("instruments.json")
}

impl Choices {
    fn load(ctx: &ToolContext) -> Choices {
        let mut all: Choices = std::fs::read(choices_file(ctx)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let provider = &ctx.runtime.provider.config;
        all.provider = instrument::request::host(&provider.base_url).zip(provider.resolved_api_key());
        all
    }

    fn save(&self, ctx: &ToolContext) -> Result<(), String> {
        let text = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::durable::write_atomic(&choices_file(ctx), &text, Some(0o600)).map_err(|e| e.to_string())
    }

    /// The key for this card's service. A key goes only to the host it was
    /// given for; one from the environment only to a service that came with
    /// Meccha, since a card is a file anybody can write.
    fn key(&self, card: &Card) -> Option<String> {
        let request = card.request.as_ref()?;
        let host = instrument::request::host(&request.url)?;
        let set = || std::env::var(&request.key).ok().filter(|_| card.from.is_none() && !request.key.is_empty());
        self.keys.get(&host).cloned().or_else(set).or_else(|| self.provider.clone().filter(|(h, _)| *h == host).map(|(_, k)| k)).filter(|k| !k.trim().is_empty())
    }
}

fn state(card: &Card, machine: &Machine, home: &Path, choices: &Choices) -> (bool, String) {
    if let Some(request) = &card.request {
        return if request.key.is_empty() || choices.key(card).is_some() { (true, "ready".into()) } else { (false, "needs the person's key: action set_up asks for it".into()) };
    }
    let Some(program) = card.program(machine, home) else {
        return (false, format!("has no program for this system ({}-{})", machine.system, machine.processor));
    };
    let files = card.all_files(machine);
    let missing = instrument::missing(home, &files);
    let short = machine.short_of(&card.need);
    let but = if short.is_empty() { String::new() } else { format!("; {}", short.join("; ")) };
    if !missing.is_empty() {
        return (false, format!("not here yet: {} to fetch{but}", instrument::size_text(left_to_fetch(home, &files))));
    }
    if !program.contains(meccha_sys::path::is_separator) && !std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).filter(|d| !d.starts_with("/mnt")).any(|d| meccha_sys::path::find_program(&d.join(&program).to_string_lossy()).is_some())) {
        return (false, format!("its program {program} is not installed"));
    }
    (true, format!("ready{but}"))
}

fn about(card: &Card, state: &str, whole: bool) -> String {
    let mut out = format!("{} ({state})\n  makes: {}\n  {}\n", card.name, card.makes, card.about);
    let place = if card.service.is_empty() { "runs here, sends nothing out".to_string() } else { format!("sends what you give it to {}", card.service) };
    out.push_str(&format!("  {place}; {}\n", if card.cost.is_empty() { "free" } else { &card.cost }));
    if whole {
        out.push_str(&format!("  licence: {}\n  input:\n", card.licence));
        for (name, field) in &card.fields {
            let more = if field.needed { "needed".to_string() } else if field.default.is_null() { "optional".to_string() } else { format!("default {}", field.default) };
            out.push_str(&format!("  - {name} ({more}{}): {}\n", if field.file { ", a file" } else { "" }, field.about));
        }
        if !card.guide.is_empty() {
            out.push_str(&format!("  How to use it well: {}\n", card.guide));
        }
    }
    out
}

/// `art/hero.png`, or `art/hero-3.png` for one of several; never a file
/// that is there already.
fn free_names(to: &Path, count: u64) -> Vec<PathBuf> {
    let stem = to.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ending = to.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let numbered = |n: u64| to.with_file_name(format!("{stem}-{n}{ending}"));
    if count == 1 && !to.exists() {
        return vec![to.to_path_buf()];
    }
    (if count == 1 { 2 } else { 1 }..).map(numbered).filter(|p| !p.exists()).take(count as usize).collect()
}

/// What was made, to look at together and measured.
fn show(files: &[PathBuf]) -> (String, Option<crate::provider::Block>) {
    let bytes: Vec<Vec<u8>> = files.iter().filter_map(|p| std::fs::read(p).ok()).collect();
    let pictures: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).filter(|b| super::fs_tools::image_info(b).is_some()).collect();
    if pictures.len() == 1 {
        if let Some(block) = files.iter().find_map(|p| super::browser::image_block(p).ok()) {
            return ("Shown below. Look at it as somebody who sees it for the first time.".into(), Some(block));
        }
    }
    if let Some(sheet) = meccha_compare::contact_sheet(&pictures).filter(|_| !pictures.is_empty()) {
        if let Some((media, w, h)) = super::fs_tools::image_info(&sheet) {
            return ("Shown below in the order listed, left to right, then the next row. Read one to see it at full size.".into(), Some(super::picture::block(&sheet, media, "what was made".into(), w, h)));
        }
    }
    let facts = files.iter().filter_map(|p| meccha_compare::measure(p, &meccha_compare::Options::default()).ok()).map(|r| r.text.lines().take(8).collect::<Vec<_>>().join("\n")).collect::<Vec<_>>().join("\n");
    (facts, None)
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()).map(|n| n as u32)
}

fn ends(asked: &Value) -> instrument::picture::Finish {
    let side = |key: &str| number(&asked[key]).filter(|n| *n > 0);
    instrument::picture::Finish { cut: asked["cut"].as_bool().unwrap_or(asked["cut"] == "true"), width: side("width"), height: side("height"), colors: side("colors").filter(|n| *n > 1).map(|n| n as usize) }
}

/// The real ones the result is held against, a few of them.
fn examples(ctx: &ToolContext) -> Vec<PathBuf> {
    ctx.state.held.lock().unwrap().as_ref().map(|h| h.examples.iter().take(3).cloned().collect()).unwrap_or_default()
}

/// Said when what was made is of another size than the real ones.
fn sizes(real: &[PathBuf], made: &[PathBuf]) -> String {
    let of = |all: &[PathBuf]| {
        let mut all: Vec<(u32, u32)> = all.iter().filter_map(|p| super::fs_tools::image_info(&std::fs::read(p).ok()?).map(|(_, w, h)| (w, h))).collect();
        all.sort_by_key(|(w, h)| w * h);
        all.get(all.len() / 2).copied()
    };
    match (of(real), of(made)) {
        (Some((w, h)), Some((mw, mh))) if mw * mh > w * h * 9 => format!("\nThe real ones are about {w}×{h} pixels, these {mw}×{mh}. If it is to be a piece like them: action finish with file, and finish {{\"cut\": true, \"height\": {h}}}."),
        _ => String::new(),
    }
}

/// A picture that is there already, brought to what it is needed as.
async fn finish_file(ctx: &ToolContext, input: &Value) -> ToolOutcome {
    let Some(file) = input["file"].as_str().filter(|f| !f.trim().is_empty()).map(|f| resolve_user_path(f, &ctx.cwd)) else {
        return ToolOutcome::err("finish needs file: the picture to finish.");
    };
    let how = ends(&input["finish"]);
    if how.is_none() {
        return ToolOutcome::err("finish needs finish: at least one of cut, width, height, colors.");
    }
    let to = match input["to"].as_str().filter(|t| !t.trim().is_empty()) {
        Some(to) => resolve_user_path(to, &ctx.cwd),
        None => ctx.cwd.join(format!("{}-finished.png", file.file_stem().unwrap_or_default().to_string_lossy())),
    };
    let to = free_names(&if to.extension().is_none() { to.with_extension("png") } else { to }, 1).remove(0);
    for (tool, asked) in [("Read", json!({"file_path": file})), ("Write", json!({"file_path": to, "content": ""}))] {
        if let crate::permissions::Decision::Deny(why) = ctx.permissions.check(tool, &asked) {
            return ToolOutcome::err(why);
        }
    }
    let (real, made) = (examples(ctx), to.clone());
    let done = tokio::task::spawn_blocking(move || {
        let bytes = instrument::picture::finish(&std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?, &how)?;
        std::fs::create_dir_all(made.parent().unwrap_or(&made)).and_then(|()| std::fs::write(&made, &bytes)).map_err(|e| format!("{}: {e}", made.display()))?;
        let size = super::fs_tools::image_info(&bytes).map_or(String::new(), |(_, w, h)| format!(", {w}×{h} pixels"));
        let all = [made];
        Ok::<_, String>((size, beside(&real, &all).unwrap_or_else(|| show(&all))))
    }).await.unwrap_or_else(|e| Err(e.to_string()));
    match done {
        Ok((size, (said, image))) => {
            ctx.state.read_files.lock().unwrap().insert(to.clone());
            ToolOutcome { output: format!("{}{size}. {said}", super::fs_tools::rel_display(&ctx.cwd, &to)), is_error: false, image, further: Vec::new() }
        }
        Err(why) => ToolOutcome::err(format!("Not finished: {why}")),
    }
}

fn beside(real: &[PathBuf], made: &[PathBuf]) -> Option<(String, Option<crate::provider::Block>)> {
    let read = |all: &[PathBuf]| all.iter().filter_map(|p| std::fs::read(p).ok()).collect::<Vec<_>>();
    let (mut all, new) = (read(real), read(made));
    if all.is_empty() {
        return None;
    }
    let count = all.len();
    all.extend(new);
    let row = super::paint::attach(meccha_compare::row(&all)?, "real ones, then what was made".into())?;
    Some((format!("Shown below at one scale: the first {count} are real ones, then yours in the order listed. Say first what a stranger would see wrong with yours beside them."), Some(row)))
}

/// What a service sent, under the name asked for: a picture in another
/// format than the name says is made into that one.
fn keep(file: &Path, bytes: Vec<u8>) -> Result<(), String> {
    let png = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let bytes = match super::fs_tools::image_info(&bytes) {
        Some((media, ..)) if png && media != "image/png" => instrument::picture::finish(&bytes, &instrument::picture::Finish::default())?,
        _ => bytes,
    };
    std::fs::write(file, bytes).map_err(|e| format!("Cannot write {}: {e}.", file.display()))
}

/// The one question before the first use: here, by a service, or not now.
async fn set_up(ctx: &ToolContext, cards: &[Card], machine: &Machine) -> ToolOutcome {
    let mut choices = Choices::load(ctx);
    let mut ways: Vec<(String, String, &Card)> = Vec::new();
    for card in cards.iter().filter(|c| c.fits(machine)) {
        let home = home(machine, &card.name);
        let (ready, said) = state(card, machine, &home, &choices);
        ways.push(match &card.request {
            _ if ready => (format!("Use {}", card.name), "It is set up already.".into(), card),
            Some(request) => (format!("Online, {}", instrument::request::host(&request.url).unwrap_or_default()), format!("Nothing to install. Needs an account and its key; {}.", if card.cost.is_empty() { "free" } else { &card.cost }), card),
            None => ("On this computer".to_string(), format!("Free, and nothing you make leaves it. {}: {said}.", card.name), card),
        });
    }
    let mut options: Vec<Value> = ways.iter().map(|(label, about, _)| json!({"label": label, "description": about})).collect();
    options.push(json!({"label": "Not now", "description": "Go on without."}));
    let asked = json!([{"header": "Making", "question": "Pictures and the like come out far better when a model built for drawing makes them and your model directs it. How should Meccha do that? You are asked once.", "options": options}]);
    let answer = match super::ask_person(ctx, &asked) {
        Ok(answer) => answer,
        Err(why) => return ToolOutcome::err(format!("The person did not choose ({why}). What is free and runs here can be fetched with action get; a service needs their key. Otherwise go on without and tell them at the end that Generate set_up would do better.")),
    };
    let answer = answer.rsplit("Answer: ").next().unwrap_or("").trim();
    let Some((_, _, card)) = ways.iter().find(|(label, ..)| label == answer) else {
        choices.later = answer == "Not now";
        let _ = choices.save(ctx);
        return ToolOutcome::ok(format!("The person answered: {answer}. Go by that."));
    };
    choices.later = false;
    if let (Some(request), None) = (&card.request, choices.key(card)) {
        let host = instrument::request::host(&request.url).unwrap_or_default();
        let place = if request.key_page.is_empty() { host.clone() } else { request.key_page.clone() };
        let key = super::ask_person(ctx, &json!([{"header": "Key", "question": format!("Make a key at {place} and paste it here. It is kept in {} on this computer, only you can read it, and it is sent only to {host}.", choices_file(ctx).display()), "options": [], "secret": true}]));
        let key = key.unwrap_or_default().rsplit("Answer: ").next().unwrap_or("").trim().to_string();
        if key.is_empty() || key == "(no answer)" || key.contains(char::is_whitespace) {
            return ToolOutcome::err("No key was given, so nothing is set up. Go on without it.");
        }
        crate::security::secrets::register(if request.key.is_empty() { "INSTRUMENT_KEY" } else { &request.key }, &key, "Generate");
        choices.keys.insert(host, key);
    }
    if let Err(why) = choices.save(ctx) {
        return ToolOutcome::err(format!("The choice could not be kept: {why}"));
    }
    if card.request.is_none() { get(ctx, card, machine).await } else { ToolOutcome::ok(about(card, "ready", true)) }
}

/// A file for the length of a run.
struct Placed(PathBuf);

impl Drop for Placed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A run that takes long goes on in the background.
async fn make_behind(ctx: &ToolContext, input: &Value, card: &Card, machine: &Machine) -> ToolOutcome {
    let (on, given, of, machine) = (ToolContext { long_goes_on: false, ..ctx.clone() }, input.clone(), card.clone(), machine.clone());
    super::behind::unless_long(ctx, &format!("{} at work", card.name), |_| async move { make(&on, &given, &of, &machine).await }).await
}

async fn make(ctx: &ToolContext, input: &Value, card: &Card, machine: &Machine) -> ToolOutcome {
    let home = home(machine, &card.name);
    let service = card.request.as_ref();
    let (ready, said) = state(card, machine, &home, &Choices::load(ctx));
    if !ready {
        return ToolOutcome::err(format!("{} is {said}. action set_up asks the person how they want it; action get fetches what can be fetched.", card.name));
    }
    // What belongs to the call is as often put among the instrument's own
    // fields: it means the same there.
    let (mut input, mut given) = (input.clone(), input.get("input").cloned().unwrap_or(json!({})));
    for key in ["to", "count", "seed", "finish"] {
        if let Some(value) = given.as_object_mut().filter(|_| !card.fields.contains_key(key)).and_then(|g| g.remove(key)) {
            if input[key].is_null() {
                input[key] = value;
            }
        }
    }
    let input = &input;
    let mut fields = given.clone();
    for (name, field) in card.fields.iter().filter(|(_, f)| f.file) {
        let mut files = Vec::new();
        for path in instrument::request::paths(given.get(name).unwrap_or(&Value::Null)) {
            let path = resolve_user_path(&path.to_string_lossy(), &ctx.cwd);
            if let crate::permissions::Decision::Deny(why) = ctx.permissions.check("Read", &json!({"file_path": path})) {
                return ToolOutcome::err(why);
            }
            if !path.is_file() {
                return ToolOutcome::err(format!("{} ({}) is not there.", path.display(), if field.about.is_empty() { name } else { &field.about }));
            }
            files.push(path);
        }
        match files.len() {
            0 => continue,
            1 if !field.many => fields[name] = json!(files[0]),
            _ if field.many => fields[name] = json!(files),
            _ => return ToolOutcome::err(format!("{name} takes one file.")),
        }
    }
    // Pictures the look found on the web are somebody's work.
    let borrowed = {
        let held = ctx.state.held.lock().unwrap();
        card.fields.iter().filter(|(_, f)| f.file).flat_map(|(n, _)| instrument::request::paths(&fields[n])).any(|p| held.as_ref().is_some_and(|h| h.examples.contains(&p)))
    };
    let finish = ends(&input["finish"]);
    // Kept until the last run is done.
    let mut placed = Vec::new();
    for (name, field) in card.fields.iter().filter(|(_, f)| f.placed) {
        let side = |key: &str| number(fields.get(key).unwrap_or(&Value::Null)).or_else(|| number(&card.fields.get(key)?.default)).filter(|n| (16..=8_192).contains(n));
        let canvas = side("width").zip(side("height"));
        let mut files = Vec::new();
        for path in instrument::request::paths(&fields[name]) {
            let read = path.clone();
            let whole = tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(read).ok()?;
                // Without a canvas of its own, only what is too small to be
                // seen well is enlarged.
                let small = super::fs_tools::image_info(&bytes).is_some_and(|(_, w, h)| w.max(h) < 512);
                Some(match canvas {
                    Some((w, h)) => Some(instrument::picture::place(&bytes, w, h)?),
                    None if small => Some(instrument::picture::place(&bytes, 1_024, 1_024)?),
                    None => None,
                })
            }).await.ok().flatten();
            let Some(whole) = whole else { return ToolOutcome::err(format!("{} is no picture that can be read.", path.display())) };
            let Some(whole) = whole else {
                files.push(path);
                continue;
            };
            let folder = if service.is_some() { std::env::temp_dir() } else { home.join("work") };
            let file = folder.join(format!("meccha-{}.png", uuid::Uuid::new_v4().simple()));
            if let Err(e) = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, whole)) {
                return ToolOutcome::err(format!("Cannot write {}: {e}.", file.display()));
            }
            files.push(file.clone());
            placed.push(Placed(file));
        }
        if !files.is_empty() {
            fields[name] = if field.many { json!(files) } else { json!(files[0]) };
        }
    }
    let count = input["count"].as_u64().unwrap_or(1).clamp(1, MANY);
    let to = resolve_user_path(input["to"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or(&format!("{}.{}", card.name, if card.ending.is_empty() { "out" } else { &card.ending })), &ctx.cwd);
    let to = if to.extension().is_none() && !card.ending.is_empty() { to.with_extension(&card.ending) } else { to };
    if let crate::permissions::Decision::Deny(why) = ctx.permissions.check("Write", &json!({"file_path": to, "content": ""})) {
        return ToolOutcome::err(why);
    }
    if let Err(e) = std::fs::create_dir_all(to.parent().unwrap_or(&ctx.cwd)) {
        return ToolOutcome::err(format!("Cannot make the folder of {}: {e}.", to.display()));
    }
    let program = card.program(machine, &home).unwrap_or_default();
    let windows = program.to_ascii_lowercase().ends_with(".exe");
    let path = |p: &Path| if windows { wslpath("-w", &p.display().to_string()).unwrap_or_else(|| p.display().to_string()) } else { p.display().to_string() };
    let first = input["seed"].as_u64().unwrap_or_else(|| uuid::Uuid::new_v4().as_u128() as u64 % 1_000_000);
    let (mut made, mut lines, mut trouble, mut finished) = (Vec::new(), Vec::new(), None, false);
    let started = Instant::now();
    let outs = free_names(&to, count);
    // A service answers several at once.
    let mut answers = Vec::new();
    if let Some(request) = service {
        let key = Choices::load(ctx).key(card);
        let client = match meccha_voice::web_client() {
            Ok(client) => client,
            Err(e) => return ToolOutcome::err(format!("No connection could be set up: {e}")),
        };
        let mut bodies = Vec::new();
        for i in 0..count {
            match instrument::request::body(card, request, &fields, first + i) {
                Ok(body) => bodies.push(body),
                Err(why) => return ToolOutcome::err(why.to_string()),
            }
        }
        answers = futures_util::future::join_all(bodies.iter().map(|b| instrument::request::send(&client, request, b, key.as_deref()))).await;
        answers.reverse();
    }
    let mut spent = None;
    for (i, out) in outs.into_iter().enumerate() {
        let seed = first + i as u64;
        let began = Instant::now();
        if service.is_some() {
            let file = out.clone();
            let kept = match answers.pop() {
                Some(Ok(answer)) => {
                    spent = answer.cost.map(|c| c + spent.unwrap_or(0.0)).or(spent);
                    tokio::task::spawn_blocking(move || keep(&file, answer.bytes)).await.unwrap_or_else(|e| Err(e.to_string()))
                }
                Some(Err(why)) => Err(why.to_string()),
                None => break,
            };
            if let Err(why) = kept {
                trouble = Some(why);
                continue;
            }
        } else {
        // Windows can only name a file that exists or whose folder does.
        let place = |p: &Path| if p == out { format!("{}{}{}", path(p.parent().unwrap_or(p)).trim_end_matches('\\'), if windows { "\\" } else { "/" }, p.file_name().unwrap_or_default().to_string_lossy()) } else { path(p) };
        let command = match card.command(&fields, &program, &home, &out, seed, &place) {
            Ok(command) => command,
            Err(why) => return ToolOutcome::err(why.to_string()),
        };
        let call = json!({"command": command, "timeout": 3_600_000, "description": format!("{} makes {}", card.name, out.file_name().unwrap_or_default().to_string_lossy())});
        // A card of the person's own is a command like any other.
        let done = if card.from.is_some() { super::registry::guarded_call(ctx, "Bash", &call).await } else { super::execute_tool(ctx, "Bash", &call).await };
        if done.is_error || !out.is_file() {
            let tail: String = done.output.chars().rev().take(1_500).collect::<Vec<_>>().into_iter().rev().collect();
            trouble = Some(format!("{} made nothing for seed {seed}. The end of what it said:\n{tail}", card.name));
            break;
        }
        }
        let how = if service.is_some() { String::new() } else { format!(" (seed {seed}, {:.0} s)", began.elapsed().as_secs_f32()) };
        let mut line = format!("{}. {}{how}", made.len() + 1, super::fs_tools::rel_display(&ctx.cwd, &out));
        if !finish.is_none() {
            let (at, full) = (out.clone(), free_names(&out.with_file_name(format!("{}-full.{}", out.file_stem().unwrap_or_default().to_string_lossy(), card.ending)), 1).remove(0));
            let kept = full.clone();
            let done = tokio::task::spawn_blocking(move || {
                let small = instrument::picture::finish(&std::fs::read(&at).map_err(|e| e.to_string())?, &finish)?;
                std::fs::rename(&at, &kept).and_then(|()| std::fs::write(&at, small)).map_err(|e| e.to_string())
            }).await.unwrap_or_else(|e| Err(e.to_string()));
            line.push_str(&match done {
                Ok(()) => { finished = true; format!(", finished; full size: {}", super::fs_tools::rel_display(&ctx.cwd, &full)) }
                Err(why) => format!(", not finished: {why}"),
            });
        }
        lines.push(line);
        ctx.state.read_files.lock().unwrap().insert(out.clone());
        made.push(out);
    }
    if made.is_empty() {
        return ToolOutcome::err(trouble.unwrap_or_else(|| "Nothing was made.".into()));
    }
    drop(placed);
    let files = made.clone();
    // Beside the real ones, at one scale: alone, everything looks right.
    let real = examples(ctx);
    let (shown, image) = tokio::task::spawn_blocking(move || {
        let sizes = sizes(&real, &files);
        let (said, image) = if finished { beside(&real, &files) } else { None }.unwrap_or_else(|| show(&files));
        (format!("{said}{sizes}"), image)
    }).await.unwrap_or_default();
    let mut output = format!("{} made {} in {:.0} s:\n{}\n{shown}", card.name, made.len(), started.elapsed().as_secs_f32(), lines.join("\n"));
    if let Some(spent) = spent {
        output.push_str(&format!("\nCost: ${spent:.3}."));
    }
    if borrowed {
        output.push_str("\nIt began from a picture found on the web, which is somebody's work. What you hand over must be an original beside it, and the person should be told: for something they publish or sell, begin from art they own or may use.");
    }
    if let Some(trouble) = trouble {
        output.push_str(&format!("\n{trouble}"));
    }
    ToolOutcome { output, is_error: false, image, further: Vec::new() }
}

pub fn has_card(config_dir: &Path, name: &str) -> bool {
    all_cards(config_dir).0.iter().any(|c| c.request.is_none() && c.name.eq_ignore_ascii_case(name))
}

/// Whether an instrument's files are on this machine.
pub async fn is_here(config_dir: &Path, name: &str) -> bool {
    let (cards, name) = (all_cards(config_dir).0, name.to_string());
    tokio::task::spawn_blocking(move || {
        let machine = machine();
        cards.iter().find(|c| c.name == name && c.request.is_none()).is_some_and(|c| c.part(&machine).is_some() && instrument::missing(&home(&machine, &c.name), &c.all_files(&machine)).is_empty())
    }).await.unwrap_or(false)
}

/// Fetch an instrument for the person, outside a session too.
pub async fn install(config_dir: &Path, name: &str) -> Result<String, String> {
    let machine = tokio::task::spawn_blocking(machine).await.unwrap_or_default();
    let cards = all_cards(config_dir).0;
    let card = cards.iter().find(|c| c.name == name).ok_or_else(|| format!("There is no card for {name}"))?;
    if !card.fits(&machine) {
        return Err(format!("{name} does not run on this machine: {}", if card.part(&machine).is_none() { "there is no program for this system".into() } else { machine.short_of(&card.need).join("; ") }));
    }
    Ok(match fetch_card(card, &machine, config_dir, &Default::default(), &Default::default()).await? {
        Some(said) => format!("{said} Ask for what you want in your own words."),
        None => "Everything it needs is here already.".into(),
    })
}

/// Delete an instrument's files, and only those.
pub async fn uninstall(config_dir: &Path, name: &str) -> Result<String, String> {
    if !is_here(config_dir, name).await {
        return Err(format!("{name} is not installed"));
    }
    let name = name.to_string();
    tokio::task::spawn_blocking(move || {
        let home = home(&machine(), &name);
        std::fs::remove_dir_all(&home).map_err(|e| format!("Cannot delete {}: {e}", home.display()))?;
        Ok(format!("{name} is gone, its files in {} too", home.display()))
    }).await.map_err(|e| e.to_string())?
}

async fn get(ctx: &ToolContext, card: &Card, machine: &Machine) -> ToolOutcome {
    let after = || about(card, &state(card, machine, &home(machine, &card.name), &Choices::load(ctx)).1, true);
    if card.request.is_some() {
        return ToolOutcome::ok(after());
    }
    if let Some(why) = too_long(ctx, card, machine) {
        return ToolOutcome::err(why);
    }
    let (on, of, machine) = (ctx.clone(), card.clone(), machine.clone());
    super::behind::unless_long(ctx, &format!("Fetching {}", card.name), |going| async move {
        let (config, clock) = (on.config_dir.clone(), on.state.clone());
        let after = || about(&of, &state(&of, &machine, &home(&machine, &of.name), &Choices::load(&on)).1, true);
        match fetch_card(&of, &machine, &config, &clock, &going).await {
            Ok(said) => ToolOutcome::ok(said.map_or_else(after, |said| format!("{said}\n{}", after()))),
            Err(why) => ToolOutcome::err(why),
        }
    }).await
}

/// Whether what is missing cannot be here before the work has to be done,
/// even at twice the speed measured on this machine: another server may be
/// faster, and what is started stops by itself when it proves too slow.
fn too_long(ctx: &ToolContext, card: &Card, machine: &Machine) -> Option<String> {
    let size = left_to_fetch(&home(machine, &card.name), &card.all_files(machine));
    let needs = std::time::Duration::from_secs_f64(size as f64 / crate::here::speed(&ctx.config_dir)?.max(1.0));
    let left = crate::clock::limit(&ctx.state)?.left();
    (needs > left * 2).then(|| format!("Not started: {} are still to fetch, about {} at the speed measured on this machine, and {} are left. Make it another way.", instrument::size_text(size), crate::clock::say(needs), crate::clock::say(left)))
}

/// The bytes still missing; what an earlier try brought is kept.
fn left_to_fetch(home: &Path, files: &[&instrument::File]) -> u64 {
    instrument::missing(home, files).iter().map(|f| f.bytes.saturating_sub(instrument::begun(home, f))).sum()
}

/// Fetch what is missing of it; `None` when nothing is.
async fn fetch_card(card: &Card, machine: &Machine, config: &Path, state: &super::AppState, going: &super::behind::Going) -> Result<Option<String>, String> {
    let home = home(machine, &card.name);
    let files = card.all_files(machine);
    let size: u64 = instrument::missing(&home, &files).iter().map(|f| f.bytes).sum();
    if size == 0 {
        return Ok(None);
    }
    std::fs::create_dir_all(&home).map_err(|e| format!("Cannot make {}: {e}.", home.display()))?;
    // Archives unpack to more than they are.
    if let Some(free) = crate::daemon::janitor::free_mib(&home).map(|m| m << 20).filter(|free| *free < size * 2 + (5 << 30)) {
        return Err(format!("{} needs {} and room to unpack; {} is free on the disk of {}. Ask the person before making room.", card.name, instrument::size_text(size), instrument::size_text(free), home.display()));
    }
    let client = meccha_voice::web_client().map_err(|e| format!("No connection could be set up: {e}"))?;
    let started = Instant::now();
    let before = size - left_to_fetch(&home, &files);
    // A line that breaks is taken up again, for as long as that brings more.
    let all = async {
        let (mut tries, mut had) = (0u32, before);
        loop {
            let why = match instrument::fetch(&client, &home, &files, &|_, _| {}).await {
                Ok(()) => return Ok(()),
                Err(why) => why.to_string(),
            };
            let have = size - left_to_fetch(&home, &files);
            tries = if have > had { 1 } else { tries + 1 };
            had = have;
            if tries > 5 {
                return Err(why);
            }
            tokio::time::sleep(std::time::Duration::from_secs(1 << tries)).await;
        }
    };
    // Held against the fastest the line was seen to be: a slow start and a
    // pause between two files say nothing about it.
    let fastest = std::sync::Mutex::new(0f64);
    let too_late = async {
        let (mut had, mut looks) = (before, 0);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let have = size - left_to_fetch(&home, &files);
            let now = have.saturating_sub(had) as f64 / 5.0;
            had = have;
            looks += u32::from(have > before);
            let speed = { let mut fastest = fastest.lock().unwrap(); *fastest = fastest.max(now); *fastest };
            going.progress.lock().unwrap().count(have as f64 * 100.0 / size as f64, 100.0);
            let left = crate::clock::limit(state).map(|l| l.left());
            if let Some(left) = left.filter(|l| looks >= 6 && (size - have) as f64 / speed > l.as_secs_f64()) {
                let needs = std::time::Duration::from_secs_f64((size - have) as f64 / speed);
                crate::here::note_speed(config, speed);
                return format!("Stopped: {} of {} are here, the rest takes about {} at the fastest it was ({} a second), and {} are left. What came is kept for another time. Make it another way.", instrument::size_text(have), instrument::size_text(size), crate::clock::say(needs), instrument::size_text(speed as u64), crate::clock::say(left));
            }
        }
    };
    tokio::select! {
        done = all => done?,
        why = too_late => return Err(why),
    }
    crate::here::note_speed(config, fastest.into_inner().unwrap());
    for program in card.program(machine, &home).iter().filter(|p| p.contains(meccha_sys::path::is_separator)) {
        let _ = meccha_sys::fs::make_executable(Path::new(program));
    }
    Ok(Some(format!("Fetched {} in {:.0} s into {}, checksums right.", instrument::size_text(size), started.elapsed().as_secs_f32(), home.display())))
}

pub fn run<'a>(ctx: &'a ToolContext, input: &'a Value) -> BoxFuture<'a, ToolOutcome> {
    Box::pin(async move {
        let folder = cards_folder(ctx);
        let (cards, bad) = all_cards(&ctx.config_dir);
        let machine = tokio::task::spawn_blocking(machine).await.unwrap_or_default();
        let name = input["name"].as_str().unwrap_or("").trim();
        let card = cards.iter().find(|c| c.name.eq_ignore_ascii_case(name));
        let names = || cards.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ");
        match (input["action"].as_str().unwrap_or(""), card) {
            ("finish", _) => finish_file(ctx, input).await,
            ("set_up", _) => set_up(ctx, &cards, &machine).await,
            ("get", Some(card)) => get(ctx, card, &machine).await,
            ("run", Some(card)) => make_behind(ctx, input, card, &machine).await,
            ("run", None) if name.is_empty() => {
                // Unnamed: the one that is ready, the person's own machine first.
                let choices = Choices::load(ctx);
                let mut ready: Vec<&Card> = cards.iter().filter(|c| c.fits(&machine) && state(c, &machine, &home(&machine, &c.name), &choices).0).collect();
                ready.sort_by_key(|c| c.request.is_some());
                match ready.first() {
                    Some(card) => make_behind(ctx, input, card, &machine).await,
                    None => ToolOutcome::err(format!("None of them is ready: {}. Action set_up asks the person how they want it.", names())),
                }
            }
            ("get" | "run", None) => ToolOutcome::err(format!("No instrument \"{name}\". There are: {}.", names())),
            ("list", Some(card)) => ToolOutcome::ok(about(card, &state(card, &machine, &home(&machine, &card.name), &Choices::load(ctx)).1, true)),
            ("list", None) => {
                let choices = Choices::load(ctx);
                let mut out: Vec<String> = cards.iter().map(|c| about(c, &state(c, &machine, &home(&machine, &c.name), &choices).1, cards.len() < 4)).collect();
                out.extend(bad.iter().map(|b| format!("Not usable: {b}")));
                out.push(format!("Something else needed (sound, music, speech, 3D, video, another style, a service the person has)? Search for what the people who do it best use now, check that it fits this machine and that its licence allows the use, and write a card as {}/NAME.json; the next list has it. Its form:\n{}", folder.display(), instrument::FORMAT));
                ToolOutcome::ok(out.join("\n"))
            }
            _ => ToolOutcome::err("action is list, set_up, get, run or finish."),
        }
    })
}

/// What can be directed on this machine, briefly, for work about to start.
pub async fn at_hand(ctx: &ToolContext) -> String {
    // Turned off is turned off: not a word about it.
    if !super::registry::catalog(ctx).iter().any(|t| t.name == "Generate") || matches!(ctx.permissions.check("Generate", &json!({"action": "run"})), crate::permissions::Decision::Deny(_)) {
        return String::new();
    }
    let (cards, choices) = (all_cards(&ctx.config_dir).0, Choices::load(ctx));
    tokio::task::spawn_blocking(move || {
        let machine = machine();
        let mut any = false;
        let mut out: String = cards.iter().filter(|c| c.fits(&machine)).map(|c| {
            let (ready, said) = state(c, &machine, &home(&machine, &c.name), &choices);
            any |= ready;
            format!("- {}: {}. {said}\n", c.name, c.makes)
        }).collect();
        if !any && !out.is_empty() {
            out.push_str(if choices.later { "None is set up, and the person said not now: go on without, and do not ask again.\n" } else { "None is set up yet: begin with action set_up, which asks the person once.\n" });
        }
        out
    })
    .await
    .unwrap_or_default()
}

/// Listing reads; fetching and making are asked for.
pub fn access(input: &Value) -> super::registry::Access {
    if input["action"].as_str() == Some("list") { super::registry::Access::ReadOnly } else { super::registry::Access::Ask }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_key_goes_only_to_the_host_it_was_given_for() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let card = |url: &str| instrument::parse(&json!({"name": "far", "makes": "x", "request": {"url": url, "key": "FAR_KEY", "body": {}}}).to_string()).unwrap();
        let mut choices = Choices::load(&ctx);
        choices.provider = Some(("mine.example".into(), "p-1".into()));
        choices.keys.insert("far.example".into(), "k-1".into());
        choices.save(&ctx).unwrap();
        assert_eq!(choices.key(&card("https://far.example/v1")).as_deref(), Some("k-1"));
        assert_eq!(choices.key(&card("https://mine.example/v1")).as_deref(), Some("p-1"));
        assert_eq!(choices.key(&card("https://far.example.evil.example/v1")), None);
        assert!(meccha_sys::fs::is_private(&choices_file(&ctx)));
        assert_eq!(Choices::load(&ctx).keys.len(), 1);
        assert!(!std::fs::read_to_string(choices_file(&ctx)).unwrap().contains("p-1"), "the provider's key stays where it is");
        let asked = run(&ctx, &json!({"action": "set_up"})).await;
        assert!(asked.is_error && asked.output.contains("did not choose"), "{}", asked.output);
    }

    #[test]
    fn nothing_that_exists_is_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("a.png");
        assert_eq!(free_names(&to, 1), [to.clone()]);
        std::fs::write(&to, "x").unwrap();
        std::fs::write(dir.path().join("a-2.png"), "x").unwrap();
        assert_eq!(free_names(&to, 1), [dir.path().join("a-3.png")]);
        assert_eq!(free_names(&to, 2), [dir.path().join("a-1.png"), dir.path().join("a-3.png")]);
    }

    #[tokio::test]
    async fn a_large_drawing_becomes_a_piece_of_its_true_size() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        image::RgbaImage::from_fn(200, 400, |x, y| image::Rgba(if (50..150).contains(&x) && (100..300).contains(&y) { [180, 30, 20, 255] } else { [220, 220, 222, 255] })).save(ctx.cwd.join("big.png")).unwrap();
        let done = run(&ctx, &json!({"action": "finish", "file": "big.png", "to": "small", "finish": {"cut": true, "height": "40"}})).await;
        assert!(!done.is_error && done.output.contains("20×40") && done.image.is_some(), "{}", done.output);
        assert!(ctx.cwd.join("big.png").exists() && ctx.cwd.join("small.png").exists());
        assert!(run(&ctx, &json!({"action": "finish", "file": "big.png"})).await.is_error);
    }

    #[tokio::test]
    async fn a_card_in_the_persons_folder_is_an_instrument() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = crate::tools::tests::test_context(dir.path());
        let folder = cards_folder(&ctx);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("echo.json"), r#"{"name": "echo", "makes": "words", "parts": [{"program": "printf"}], "fields": {"words": {"needed": true}}, "run": "{program} %s {words} > {out}", "ending": "txt"}"#).unwrap();
        std::fs::write(folder.join("bad.json"), "{").unwrap();
        let list = run(&ctx, &json!({"action": "list"})).await.output;
        assert!(list.contains("echo (ready)") && list.contains("Not usable") && list.contains("\"run\""), "{list}");
        let made = run(&ctx, &json!({"action": "run", "name": "echo", "input": {"words": "it's {out} $HOME"}, "to": "said"})).await;
        assert!(!made.is_error, "{}", made.output);
        assert_eq!(std::fs::read_to_string(ctx.cwd.join("said.txt")).unwrap(), "it's {out} $HOME");
        assert!(run(&ctx, &json!({"action": "run", "name": "echo", "input": {}})).await.is_error);
        assert!(!run(&ctx, &json!({"action": "run", "name": "echo", "input": {"words": "a", "count": 2, "to": "two.txt"}})).await.is_error);
        assert!(ctx.cwd.join("two-1.txt").exists() && ctx.cwd.join("two-2.txt").exists());
        assert!(run(&ctx, &json!({"action": "run", "name": "echo", "input": {"words": "a", "tone": 1}})).await.output.contains("takes no"));
    }
}
