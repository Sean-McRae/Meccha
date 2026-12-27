//! What really works on this machine, tried once and kept.
//!
//! That a program is installed does not say that it runs: a renderer may
//! need a display, an encoder a card, a package manager another way in. Left
//! to the model, every session finds that out anew by failing. When
//! something is to be made, Meccha tries what is here in the background, at
//! the lowest priority, and keeps the answer until the program changes. What
//! failed in one session is known in the next.

use crate::tools::ToolContext;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Machine {
    tried: BTreeMap<String, Fact>,
    /// Bytes a second of the last long download.
    speed: Option<f64>,
    failed: Vec<Failed>,
}

#[derive(Serialize, Deserialize)]
struct Fact {
    /// What was tried: another version is tried again.
    of: String,
    said: String,
}

#[derive(Serialize, Deserialize)]
struct Failed {
    key: String,
    program: String,
    line: String,
    /// The sessions it was seen in, the first two.
    sessions: Vec<String>,
}

static FILE: Mutex<()> = Mutex::new(());

fn file(config: &Path) -> PathBuf {
    config.join("machine.json")
}

fn read(dir: &Path) -> Machine {
    std::fs::read(file(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Where what was tried is kept for all sessions of this machine, whatever
/// configuration they use.
fn shared() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("MECCHA_MACHINE_DIR").map(PathBuf::from).or_else(|| Some(dirs::cache_dir()?.join("meccha")))
}

fn load(config: &Path) -> Machine {
    let mut machine = read(config);
    if let Some(dir) = shared() {
        machine.tried.extend(read(&dir).tried);
    }
    machine
}

fn change<T>(config: &Path, with: impl FnOnce(&mut Machine) -> T) -> T {
    let _one = FILE.lock().unwrap_or_else(|p| p.into_inner());
    let mut machine = read(config);
    let out = with(&mut machine);
    if let Ok(text) = serde_json::to_vec_pretty(&machine) {
        let _ = crate::durable::write_atomic(&file(config), &text, Some(0o600));
    }
    out
}

pub fn speed(config: &Path) -> Option<f64> {
    load(config).speed
}

/// The fastest a download was; nothing from one too short to measure.
pub fn note_speed(config: &Path, speed: f64) {
    if speed > 0.0 {
        change(config, |m| m.speed = Some(speed));
    }
}

/// One thing to try. `daily`: cheap, and what it finds changes without the
/// program changing (packages, fonts, models).
struct Probe {
    name: &'static str,
    program: &'static str,
    daily: bool,
    /// The memory it may take, in MB.
    takes: u64,
    run: fn(&Path) -> String,
}

const PROBES: &[Probe] = &[
    Probe { name: "Python", program: "python3", daily: true, takes: 200, run: python },
    Probe { name: "Compilers", program: "", daily: true, takes: 500, run: compilers },
    Probe { name: "ffmpeg", program: "ffmpeg", daily: false, takes: 500, run: ffmpeg },
    Probe { name: "Fonts", program: "fc-list", daily: true, takes: 50, run: fonts },
    Probe { name: "Sound", program: "", daily: true, takes: 50, run: sound },
    Probe { name: "Ollama models", program: "ollama", daily: true, takes: 50, run: ollama },
    // The slowest last.
    Probe { name: "Blender", program: "blender", daily: false, takes: 1500, run: blender },
];

fn find(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&path).filter(|d| !d.starts_with("/mnt")).map(|d| d.join(program)).find(|p| p.is_file());
    found
}

/// Said of what a busy machine did not get done in time. It says nothing
/// lasting, so it is tried again another day.
const UNSETTLED: &str = "it was not done after 90 s, which may be the load at that moment";

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn identity(probe: &Probe) -> Option<String> {
    let mut of = if probe.daily { today() } else { String::new() };
    if !probe.program.is_empty() {
        let path = find(probe.program)?;
        let path = meccha_sys::path::canonicalize(&path).unwrap_or(path);
        let meta = std::fs::metadata(&path).ok()?;
        // A small one is a script that starts another program, and may be
        // written anew with the same words.
        let same = if meta.len() < 65_536 { std::fs::read(&path).ok().map(|b| crate::memory::content_hash(&b)) } else { None };
        let changed = same.unwrap_or_else(|| meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs()).to_string());
        of.push_str(&format!(" {} {} {changed}", path.display(), meta.len()));
    }
    Some(of)
}

/// Run one program in `dir` to its end or `most`; whether it went well, how
/// long it took, and what it said.
fn run(dir: &Path, program: &str, args: &[&str], most: Duration) -> (bool, Duration, String) {
    use meccha_sys::proc::SpawnGroup as _;
    let began = Instant::now();
    let out = dir.join("said");
    let Ok(said) = std::fs::File::create(&out) else { return (false, began.elapsed(), String::new()) };
    let Ok(errors) = said.try_clone() else { return (false, began.elapsed(), String::new()) };
    let mut command = Command::new(if cfg!(windows) { program } else { "nice" });
    if !cfg!(windows) {
        command.args(["-n", "19", program]);
    }
    let child = command.args(args).current_dir(dir).stdin(Stdio::null()).stdout(said).stderr(errors).spawn_group();
    let Ok(mut child) = child else { return (false, began.elapsed(), String::new()) };
    let well = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if began.elapsed() < most => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                crate::tools::shell::stop_group(child.id() as i32);
                let _ = child.wait();
                break false;
            }
        }
    };
    (well, began.elapsed(), std::fs::read(&out).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default())
}

/// Where a program is that a plugin names, if it is here.
pub fn place(program: &str) -> Option<PathBuf> {
    let on = |name: &str| if cfg!(windows) || name.contains(std::path::is_separator) { meccha_sys::path::find_program(name) } else { find(name) };
    // `python3` is `python` on Windows.
    on(program).or_else(|| on(program.trim_end_matches(|c: char| c.is_ascii_digit())))
}

/// The version of a program that is here, as it says itself (empty when it
/// says none); nothing when it is not here. Each is asked once.
pub fn version(program: &str) -> Option<String> {
    static KNOWN: Mutex<std::collections::BTreeMap<String, Option<String>>> = Mutex::new(std::collections::BTreeMap::new());
    if let Some(known) = KNOWN.lock().unwrap().get(program) {
        return known.clone();
    }
    let version = place(program).map(|path| {
        let dir = std::env::temp_dir().join(format!("meccha-version-{}", uuid::Uuid::new_v4().simple()));
        if std::fs::create_dir(&dir).is_err() {
            return String::new();
        }
        let (_, _, said) = run(&dir, &path.to_string_lossy(), &["--version"], SHORT);
        let _ = std::fs::remove_dir_all(&dir);
        said.split(|c: char| c.is_whitespace() || c == ',').map(|w| w.trim_start_matches(|c: char| !c.is_ascii_digit())).map(|w| w.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>()).find(|w| w.trim_end_matches('.').contains('.')).unwrap_or_default().trim_end_matches('.').to_string()
    });
    KNOWN.lock().unwrap().insert(program.into(), version.clone());
    version
}

/// The line that says why, from what a program printed.
fn why(said: &str) -> String {
    let line = crate::memory::recall::error_lines(said).pop().or_else(|| said.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string));
    clip(line.as_deref().unwrap_or("no reason given"), 140)
}

fn clip(line: &str, most: usize) -> String {
    let line = line.trim();
    let short: String = line.chars().take(most).collect();
    if short.len() < line.len() { format!("{short}…") } else { short }
}

fn listed(names: &[String], most: usize) -> String {
    let more = names.len().saturating_sub(most);
    let shown = names.iter().take(most).cloned().collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} and {more} more") } else { shown }
}

const SHORT: Duration = Duration::from_secs(20);

fn python(dir: &Path) -> String {
    // The largest first: they carry the most and take longest to fetch.
    const ASK: &str = "import importlib.metadata as m,importlib.util as u,sysconfig,os,sys\nn={x.metadata['Name']:sum(f.size or 0 for f in x.files or []) for x in m.distributions()}\nn=sorted(n,key=lambda x:-n[x])\nprint(sys.version.split()[0]);print(bool(u.find_spec('pip')),bool(u.find_spec('ensurepip')),os.path.exists(os.path.join(sysconfig.get_path('stdlib'),'EXTERNALLY-MANAGED')))\nprint('\\n'.join(x for x in n if x))";
    let (well, _, said) = run(dir, "python3", &["-c", ASK], SHORT);
    let mut lines = said.lines();
    let (Some(version), Some(ways)) = (lines.next(), lines.next()) else { return String::new() };
    if !well {
        return String::new();
    }
    let way = match ways.split(' ').collect::<Vec<_>>()[..] {
        ["False", "False", _] => "there is no pip and no way to make a venv with one",
        [_, "True", "True"] => "pip installs only into a venv, or with --break-system-packages",
        [_, _, "True"] => "pip installs only with --break-system-packages, and a new venv has no pip",
        _ => "pip install works as usual",
    };
    let names: Vec<String> = lines.map(str::to_string).collect();
    format!("{version}; {way}; packages, the largest first: {}", listed(&names, 50))
}

fn compilers(dir: &Path) -> String {
    let c = "#include <stdio.h>\nint main(){puts(\"ok\");return 0;}";
    let ways: &[(&str, &str, &str, &[&str])] = &[
        ("cc", "t.c", c, &["t.c", "-o", "t"]),
        ("c++", "t.cpp", c, &["t.cpp", "-o", "t"]),
        ("rustc", "t.rs", "fn main(){println!(\"ok\")}", &["t.rs", "-o", "t"]),
        ("go", "t.go", "package main\nfunc main(){println(\"ok\")}", &["build", "-o", "t", "t.go"]),
        ("javac", "T.java", "class T{}", &["T.java"]),
    ];
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (program, name, text, args) in ways {
        if find(program).is_none() || std::fs::write(dir.join(name), text).is_err() {
            continue;
        }
        let _ = std::fs::remove_file(dir.join("t"));
        let (well, _, said) = run(dir, program, args, SHORT);
        let runs = well && (*program == "javac" || run(dir, "./t", &[], SHORT).0);
        if runs { good.push(program.to_string()) } else { bad.push(format!("{program} does not ({})", why(&said))) }
    }
    if !good.is_empty() {
        good = vec![format!("{} build{} a program that runs", good.join(", "), if good.len() == 1 { "s" } else { "" })];
    }
    good.into_iter().chain(bad).collect::<Vec<_>>().join("; ")
}

fn ffmpeg(dir: &Path) -> String {
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for (source, codec, name) in [
        ("testsrc=d=0.2:s=320x180", "-c:v", "libx264"), ("testsrc=d=0.2:s=320x180", "-c:v", "libx265"), ("testsrc=d=0.2:s=320x180", "-c:v", "libvpx-vp9"),
        ("testsrc=d=0.2:s=320x180", "-c:v", "libsvtav1"), ("testsrc=d=0.2:s=320x180", "-c:v", "h264_nvenc"),
        ("sine=d=0.2", "-c:a", "aac"), ("sine=d=0.2", "-c:a", "libmp3lame"), ("sine=d=0.2", "-c:a", "libopus"),
    ] {
        let mut args = vec!["-v", "error", "-f", "lavfi", "-i", source, codec, name];
        if codec == "-c:v" {
            args.extend(["-pix_fmt", "yuv420p"]);
        }
        args.extend(["-f", "null", "-"]);
        if run(dir, "ffmpeg", &args, SHORT).0 { good.push(name) } else { bad.push(name) }
    }
    if good.is_empty() {
        return "does not encode anything here".into();
    }
    format!("encodes with {}{}", good.join(", "), if bad.is_empty() { String::new() } else { format!("; not with {}", bad.join(", ")) })
}

fn fonts(dir: &Path) -> String {
    let (_, _, said) = run(dir, "fc-list", &[":", "family"], SHORT);
    let mut names: Vec<String> = said.lines().map(|l| l.split(',').next().unwrap_or(l).trim().to_string()).filter(|l| !l.is_empty()).collect();
    names.sort();
    names.dedup();
    if names.is_empty() { "none".into() } else { listed(&names, 40) }
}

fn sound(_: &Path) -> String {
    let banks: Vec<String> = ["/usr/share/sounds/sf2", "/usr/share/sounds/sf3", "/usr/share/soundfonts"].iter().flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "sf2" || e == "sf3")).map(|p| p.display().to_string()).collect();
    let card = std::fs::read_to_string("/proc/asound/cards").is_ok_and(|t| !t.trim().is_empty() && !t.contains("no soundcards"));
    let banks = if banks.is_empty() { String::new() } else { format!("; soundfonts: {}", listed(&banks, 6)) };
    if card { format!("a sound card is there{banks}") } else { format!("no sound card in here, so nothing can be heard: write to a file and measure it{banks}") }
}

fn ollama(dir: &Path) -> String {
    let (well, _, said) = run(dir, "ollama", &["list"], Duration::from_secs(5));
    if well { models(&said) } else { String::new() }
}

/// `name:tag  id  4.7 GB  3 weeks ago` in the table it prints.
fn models(table: &str) -> String {
    let rows: Vec<String> = table.lines().skip(1).filter_map(|l| {
        let words: Vec<&str> = l.split_whitespace().collect();
        let at = words.iter().position(|w| matches!(*w, "GB" | "MB" | "KB")).filter(|at| *at > 1)?;
        Some(format!("{} ({} {})", words[0], words[at - 1], words[at]))
    }).collect();
    listed(&rows, 20)
}

fn blender(dir: &Path) -> String {
    // The scene every Blender starts with, small, by each of its renderers.
    const TRY: &str = "import bpy,sys,time\nwant,out=sys.argv[-2:]\ns=bpy.context.scene;r=s.render\nr.resolution_x,r.resolution_y,r.resolution_percentage,r.filepath=640,360,100,out\nif want=='EEVEE':\n  try: r.engine='BLENDER_EEVEE_NEXT'\n  except TypeError: r.engine='BLENDER_EEVEE'\nelse:\n  r.engine='CYCLES';s.cycles.samples=32\n  if want=='CARD':\n    p=bpy.context.preferences.addons['cycles'].preferences;kind=''\n    for t in ('OPTIX','CUDA','HIP','ONEAPI','METAL'):\n      try: p.compute_device_type=t;p.get_devices()\n      except Exception: continue\n      if any(d.type==t for d in p.devices): kind=t;break\n    if not kind: print('HERE none');sys.exit()\n    for d in p.devices: d.use=d.type==kind\n    s.cycles.device='GPU'\nt=time.time();bpy.ops.render.render(write_still=True);print('HERE %.1f'%(time.time()-t))\n";
    if std::fs::write(dir.join("try.py"), TRY).is_err() {
        return String::new();
    }
    let trial = |want: &str, display: bool| -> Result<f64, String> {
        let picture = dir.join("frame.png");
        let _ = std::fs::remove_file(&picture);
        let place = picture.display().to_string();
        let mut args = if display { vec!["-a", "blender"] } else { Vec::new() };
        args.extend(["-b", "--factory-startup", "-P", "try.py", "--", want, &place]);
        let (_, took, said) = run(dir, if display { "xvfb-run" } else { "blender" }, &args, Duration::from_secs(90));
        let time = said.lines().find_map(|l| l.strip_prefix("HERE "));
        match time.and_then(|t| t.parse().ok()) {
            Some(time) if std::fs::metadata(&picture).is_ok_and(|m| m.len() > 0) => Ok(time),
            _ if time == Some("none") => Err("none".into()),
            _ if took >= Duration::from_secs(90) => Err(UNSETTLED.into()),
            _ => Err(why(&said)),
        }
    };
    let mut out = Vec::new();
    match trial("CYCLES", false) {
        Ok(t) => out.push(format!("Cycles on the processor works: {t:.1} s for the start scene at 640x360, 32 samples")),
        Err(why) if why == UNSETTLED => out.push(format!("Cycles on the processor: not known, {why}")),
        Err(why) => out.push(format!("Cycles does not render ({why})")),
    }
    match trial("CARD", false) {
        Ok(t) => out.push(format!("on the graphics card {t:.1} s")),
        Err(why) if why == "none" => out.push("no graphics card it can use".into()),
        Err(why) if why == UNSETTLED => out.push(format!("on the graphics card: not known, {why}")),
        Err(why) => out.push(format!("not on the graphics card ({why})")),
    }
    match trial("EEVEE", false) {
        Ok(t) => out.push(format!("EEVEE works: {t:.1} s")),
        Err(why) => {
            out.push(format!("EEVEE does not render as it is ({why})"));
            if find("xvfb-run").is_some() {
                out.push(match trial("EEVEE", true) {
                    Ok(t) => format!("under xvfb-run -a it does: {t:.1} s"),
                    Err(why) => format!("nor under xvfb-run ({why}): do not spend time on it"),
                });
            }
        }
    }
    out.join("; ")
}

/// Something is to be made: have what is here tried, once, beside the work.
pub fn find_out(ctx: &ToolContext) {
    ctx.state.making.store(true, Ordering::SeqCst);
    static BUSY: AtomicBool = AtomicBool::new(false);
    if cfg!(test) || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let place = shared().unwrap_or_else(|| ctx.config_dir.clone());
    std::thread::spawn(move || {
        try_all(&place);
        BUSY.store(false, Ordering::SeqCst);
    });
}

/// Whether trying something leaves the work beside it enough: three times
/// what it may take is free. Where the system does not say, it is tried.
fn roomy(takes: u64, free: Option<u64>) -> bool {
    free.is_none_or(|free| free >= takes * 3 << 20)
}

/// One process of the machine tries; the others go on without, and read what
/// it found as soon as it is there.
fn try_all(config: &Path) {
    let open = |path: PathBuf| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok();
    let lock = std::fs::create_dir_all(config).ok().and_then(|_| open(config.join("trying.lock")));
    let Some(_one) = lock.filter(|f| meccha_sys::fs::try_lock(f).is_ok()) else { return };
    // Sessions that each have a home of their own still share the memory.
    let everywhere = if cfg!(test) { None } else { open("/dev/shm/meccha-trying.lock".into()) };
    if everywhere.as_ref().is_some_and(|f| meccha_sys::fs::try_lock(f).is_err()) {
        return;
    }
    let kept = read(config);
    let place = config.join(format!("trying-{}", std::process::id()));
    if std::fs::create_dir_all(&place).is_err() {
        return;
    }
    let mut cheap = Vec::new();
    for probe in PROBES {
        let Some(of) = identity(probe) else { continue };
        if kept.tried.get(probe.name).is_some_and(|f| f.of == of || f.of == today()) {
            continue;
        }
        if !roomy(probe.takes, crate::tools::free_memory()) {
            continue;
        }
        let dir = place.join(probe.name.replace(' ', "-"));
        if std::fs::create_dir(&dir).is_err() {
            continue;
        }
        let said = (probe.run)(&dir);
        let fact = (probe.name.to_string(), Fact { of: if said.contains(UNSETTLED) { today() } else { of }, said });
        // Told together, so that the model hears of it twice at most.
        cheap.push(fact);
        if probe.name == "Ollama models" {
            keep(config, &mut cheap);
        }
    }
    keep(config, &mut cheap);
    let _ = std::fs::remove_dir_all(&place);
}

fn keep(config: &Path, facts: &mut Vec<(String, Fact)>) {
    if !facts.is_empty() {
        change(config, |m| m.tried.extend(facts.drain(..)));
    }
}

/// For the first look at the machine in every session: what the programs
/// themselves can do here. The long lists (packages, fonts) come only when
/// something is to be made.
pub fn known(config: &Path) -> Option<String> {
    let machine = load(config);
    let said: Vec<String> = PROBES.iter().filter(|p| !p.daily && find(p.program).is_some()).filter_map(|p| Some((p.name, &machine.tried.get(p.name)?.said))).filter(|(_, said)| !said.is_empty()).map(|(name, said)| format!("{name}: {said}")).collect();
    (!said.is_empty()).then(|| format!("Tried here in an earlier session, by running it: {}", said.join(". ")))
}

/// What is known about this machine, for work that makes something.
pub fn text(ctx: &ToolContext) -> Option<String> {
    if !ctx.state.making.load(Ordering::SeqCst) {
        return None;
    }
    let machine = load(&ctx.config_dir);
    let there = |p: &Probe| p.program.is_empty() || find(p.program).is_some();
    let mut out: Vec<String> = PROBES.iter().filter(|p| there(p)).filter_map(|p| machine.tried.get(p.name).map(|f| (p.name, &f.said))).filter(|(_, said)| !said.is_empty()).map(|(name, said)| format!("- {name}: {said}")).collect();
    if let Some(speed) = machine.speed {
        out.push(format!("- Downloads: at most {} in a minute, the last time", crate::tools::human_bytes((speed * 60.0) as u64)));
    }
    out.extend(machine.failed.iter().rev().filter(|f| f.sessions.len() > 1).take(5).map(|f| format!("- Failed in more than one session, {}: {}", f.program, f.line)));
    (!out.is_empty()).then(|| format!("Tried on this machine, by running it:\n{}", out.join("\n")))
}

/// Keep how a program failed when the reason has nothing to do with the
/// person's files. `Some` when it failed the same way in an earlier session.
pub fn note_failure(ctx: &ToolContext, command: &str, output: &str) -> Option<String> {
    let key = crate::memory::recall::signature(output)?.hash;
    let line = crate::memory::recall::error_lines(output).pop()?;
    let words = |text: &str| text.split(|c: char| c.is_whitespace() || "\"'`;|&()<>=:,[]{}".contains(c)).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let theirs = |w: &String| w.contains(&*ctx.cwd.to_string_lossy()) || (w.contains(['.', '/']) && ctx.cwd.join(w).exists() && !Path::new(w).is_absolute());
    if words(&line).iter().any(theirs) {
        return None;
    }
    let program = words(command).into_iter().find(|w| !w.contains('=') && find(w).is_some())?;
    let line = crate::security::secrets::redact(&clip(&line, 200)).into_owned();
    let session = crate::memory::content_hash(ctx.session_id.as_bytes());
    change(&ctx.config_dir, |m| {
        let known = m.failed.iter().position(|f| f.key == key && f.program == program).map(|at| m.failed.remove(at));
        let mut entry = known.unwrap_or(Failed { key, program, line, sessions: Vec::new() });
        let before = !entry.sessions.is_empty() && !entry.sessions.contains(&session);
        if entry.sessions.len() < 2 && !entry.sessions.contains(&session) {
            entry.sessions.push(session);
        }
        let said = before.then(|| format!("[{} failed with this in an earlier session on this machine too, with other files: it is more likely the machine than your call.]", entry.program));
        m.failed.push(entry);
        let over = m.failed.len().saturating_sub(80);
        m.failed.drain(..over);
        said
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_tried_by_one_session_and_with_room_beside_them() {
        let dir = tempfile::tempdir().unwrap();
        let other = std::fs::File::create(dir.path().join("trying.lock")).unwrap();
        meccha_sys::fs::try_lock(&other).unwrap();
        try_all(dir.path());
        assert!(!file(dir.path()).exists(), "another one is at it");
        assert!(roomy(1500, Some(5 << 30)) && !roomy(1500, Some(4 << 30)) && roomy(1500, None));
    }

    #[test]
    fn a_failure_of_the_machine_is_known_in_the_next_session() {
        let (dir, config) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join("film.py"), "x").unwrap();
        let session = |id: &str| {
            let mut ctx = crate::tools::tests::test_context(dir.path());
            (ctx.config_dir, ctx.session_id) = (config.path().to_path_buf(), id.into());
            ctx
        };
        let said = "Error: Unable to open a display";
        assert_eq!(note_failure(&session("a"), "bash film.sh", said), None);
        assert_eq!(note_failure(&session("a"), "bash film.sh", said), None);
        assert!(note_failure(&session("b"), "bash other.sh", said).unwrap().starts_with("[bash failed with this"));
        // About the person's own file it says nothing about the machine.
        assert_eq!(note_failure(&session("a"), "python3 film.py", "film.py: SyntaxError: invalid syntax"), None);
        assert_eq!(note_failure(&session("b"), "python3 film.py", "film.py: SyntaxError: invalid syntax"), None);
        let ctx = session("c");
        assert_eq!(text(&ctx), None);
        ctx.state.making.store(true, Ordering::SeqCst);
        assert!(text(&ctx).unwrap().contains("more than one session, bash: Error: Unable to open a display"));
        assert_eq!(load(config.path()).failed.len(), 1);
    }

    #[test]
    fn what_is_here_is_tried_by_running_it() {
        let dir = tempfile::tempdir().unwrap();
        if find("cc").is_some() {
            assert!(compilers(dir.path()).contains("cc"), "{}", compilers(dir.path()));
        }
        let (well, took, said) = run(dir.path(), "bash", &["-c", "echo a; echo 'fatal: no card' >&2; sleep 9"], Duration::from_millis(300));
        assert!(!well && took < Duration::from_secs(5) && why(&said) == "fatal: no card", "{said}");
        assert_eq!(models("NAME ID SIZE MODIFIED\nqwen:32b ab12 19 GB 3 weeks ago\nfar:cloud cd34 - 2 days ago"), "qwen:32b (19 GB)");
    }

    #[test]
    fn what_a_program_can_do_is_known_in_every_later_session() {
        let config = tempfile::tempdir().unwrap();
        assert_eq!(known(config.path()), None);
        let fact = |said: &str| Fact { of: String::new(), said: said.into() };
        keep(config.path(), &mut vec![("ffmpeg".into(), fact("encodes with aac")), ("Python".into(), fact("3.10"))]);
        let there = find("ffmpeg").is_some();
        assert_eq!(known(config.path()), there.then(|| "Tried here in an earlier session, by running it: ffmpeg: encodes with aac".to_string()));
    }

    #[test]
    fn the_line_is_measured_by_long_downloads() {
        let config = tempfile::tempdir().unwrap();
        note_speed(config.path(), 0.0);
        assert_eq!(speed(config.path()), None);
        note_speed(config.path(), 5_000_000.0);
        assert_eq!(speed(config.path()), Some(5_000_000.0));
    }
}
