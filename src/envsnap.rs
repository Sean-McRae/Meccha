//! One-time environment snapshot: a fast, deterministic probe of the
//! workspace at session start (working directory, git branch and changes,
//! project manifests and the build/test commands they imply, toolchain
//! versions, top-level entries). It is attached once to the first prompt of
//! a session, never to the system prompt, so the cached prefix stays the
//! same from session to session. It saves the exploration turns a model
//! otherwise spends on `ls`, `git status` and "how are tests run here".
//!
//! The probes begin with the program ([`begin`]), beside everything else that
//! comes before the first request, and share one time budget
//! ([`PROBE_BUDGET`]) counted from then: a probe that has not answered by
//! then (a huge repository, a slow toolchain shim) is not waited for. What
//! it says later joins a later request ([`Snapshot::late`]). What is true of
//! the machine (its card, its programs and their versions) is remembered from
//! the session before and looked at again meanwhile: only a change is told.

use crate::voice::talk::{mouth, natural};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const ENV_OPEN: &str = "<environment>";
pub const ENV_CLOSE: &str = "</environment>";

/// The most a first request waits for the snapshot, counted from the start of
/// the probes, which run side by side.
pub const PROBE_BUDGET: Duration = Duration::from_millis(300);
/// How long a probe may go on for a later request.
const LATE: Duration = if cfg!(test) { PROBE_BUDGET } else { Duration::from_secs(10) };
/// Probes that began longer ago than this say how it was, not how it is.
const STANDS_FOR: Duration = Duration::from_secs(30);

/// Changed paths named in the git line; the rest are counted.
const MAX_CHANGED_PATHS: usize = 8;
/// Top-level entries listed; the rest are counted.
const MAX_TOP_LEVEL: usize = 40;

/// Off with `MECCHA_ENV_SNAPSHOT=0` (or `off`/`false`).
pub fn enabled() -> bool {
    !matches!(
        std::env::var("MECCHA_ENV_SNAPSHOT").map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Ok("0") | Ok("off") | Ok("false") | Ok("no")
    )
}

/// What one probe found, said as its line in the snapshot; empty when it
/// found nothing.
type Said = (Fact, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    Git,
    Toolchains,
    Graphics,
    Instruments,
}

/// The probes of one folder, under way.
struct Probes {
    cwd: PathBuf,
    began: Instant,
    project: Project,
    /// Facts not said yet.
    open: Vec<Fact>,
    /// Facts as an earlier session found them.
    kept: Vec<Said>,
    says: Receiver<Said>,
}

static BEGUN: Mutex<Option<Probes>> = Mutex::new(None);

/// Where facts about the machine are kept between sessions.
fn keep() -> Option<PathBuf> {
    (!cfg!(test)).then(|| crate::config::config_dir().join("machine"))
}

/// A fact in there, and what it holds for: another PATH may find others.
struct Kept {
    file: PathBuf,
    of: String,
}

impl Kept {
    fn new(dir: &Path, fact: Fact, of: impl std::hash::Hash) -> Kept {
        use std::hash::Hasher as _;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        of.hash(&mut hasher);
        Kept { file: dir.join(format!("{fact:?}.txt").to_ascii_lowercase()), of: format!("{:016x}\n", hasher.finish()) }
    }

    fn read(&self) -> Option<String> {
        std::fs::read_to_string(&self.file).ok()?.strip_prefix(&self.of).map(str::to_string)
    }

    fn write(&self, line: &str) {
        if self.read().as_deref() != Some(line) {
            let _ = self.file.parent().map(std::fs::create_dir_all);
            let _ = crate::durable::write_atomic(&self.file, format!("{}{line}", self.of).as_bytes(), Some(0o600));
        }
    }
}

/// Begin to look at `cwd`, before anybody asks for the snapshot.
pub fn begin(cwd: &Path) {
    if enabled() {
        *BEGUN.lock().unwrap_or_else(|p| p.into_inner()) = Some(Probes::start(cwd, LATE, keep()));
    }
}

/// The snapshot as far as it is known, and what is still to come.
pub struct Snapshot {
    pub text: String,
    probes: Probes,
    /// Come since, and not told yet.
    since: Vec<Said>,
}

impl Snapshot {
    /// What came too late for the first request, once all of it is there:
    /// the same lines the snapshot would have had.
    pub fn late(&mut self) -> Option<String> {
        while !self.probes.open.is_empty() {
            match self.probes.says.try_recv() {
                Ok(one) => self.probes.hear(one, &mut self.since),
                Err(TryRecvError::Disconnected) => self.probes.open.clear(),
                Err(TryRecvError::Empty) => return None,
            }
        }
        let mut said = std::mem::take(&mut self.since);
        said.sort();
        (!said.is_empty()).then(|| format!("{ENV_OPEN}\nMore of the snapshot of the workspace, as it was when this session started:\n{}{ENV_CLOSE}", said.into_iter().map(|(_, line)| line).collect::<String>()))
    }
}

/// The snapshot block for `cwd`, stamped with the local time.
pub fn snapshot(cwd: &Path) -> Snapshot {
    let begun = BEGUN.lock().unwrap_or_else(|p| p.into_inner()).take();
    let probes = begun.filter(|p| p.cwd == cwd && p.began.elapsed() < STANDS_FOR).unwrap_or_else(|| Probes::start(cwd, LATE, keep()));
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M %:z").to_string();
    told(probes, PROBE_BUDGET, &stamp)
}

impl Probes {
    fn start(cwd: &Path, most: Duration, keep: Option<PathBuf>) -> Probes {
        let began = Instant::now();
        let deadline = began + most;
        let project = detect_project(cwd);
        let (tell, says) = channel::<Said>();
        let open = vec![Fact::Git, Fact::Toolchains, Fact::Graphics, Fact::Instruments];
        let path = std::env::var_os("PATH").unwrap_or_default();
        let voice = voice();
        let place = |fact: Fact| {
            let dir = keep.as_ref()?;
            Some(match fact {
                Fact::Git => return None,
                Fact::Toolchains => Kept::new(dir, fact, (&path, cwd, &project.toolchains)),
                Fact::Graphics => Kept::new(dir, fact, ()),
                Fact::Instruments => Kept::new(dir, fact, (&path, INSTRUMENTS, &voice)),
            })
        };
        let kept = open.iter().filter_map(|fact| Some((*fact, place(*fact)?.read()?))).collect();
        let probe = |fact: Fact, look: Box<dyn FnOnce() -> String + Send>| {
            let (tell, place) = (tell.clone(), place(fact));
            std::thread::spawn(move || {
                let line = look();
                // Cut short, it may have missed something.
                if let Some(place) = place.filter(|_| Instant::now() < deadline) {
                    place.write(&line);
                }
                let _ = tell.send((fact, line));
            });
        };
        let (here, toolchains) = (cwd.to_path_buf(), project.toolchains.clone());
        probe(Fact::Git, Box::new(move || git(&here, deadline)));
        let here = cwd.to_path_buf();
        probe(Fact::Toolchains, Box::new(move || {
            let here = &here;
            let versions: Vec<String> = std::thread::scope(|scope| {
                let asked: Vec<_> = toolchains.iter().map(|(program, args)| scope.spawn(move || run(here, program, args, deadline))).collect();
                asked.into_iter().filter_map(|p| p.join().ok().flatten()).filter_map(|out| out.lines().next().map(|l| l.trim().to_string())).filter(|l| !l.is_empty()).collect()
            });
            if versions.is_empty() { String::new() } else { format!("Toolchains: {}\n", versions.join(" · ")) }
        }));
        probe(Fact::Graphics, Box::new(move || {
            // Unsaid, models leave it idle or ask first.
            graphics(deadline).or_else(|| has_card(Path::new("/")).then(|| "there is one".to_string())).map(|gpu| format!("Graphics card: {}. It is there to be used, by whatever program can draw or compute on it; nobody needs to be asked.\n", gpu.replace('\n', " · "))).unwrap_or_default()
        }));
        let (searched, said) = (path.clone(), voice.clone());
        probe(Fact::Instruments, Box::new(move || {
            let here = on_path(INSTRUMENTS, &searched, deadline);
            let programs = if here.is_empty() { String::new() } else { format!("Programs here for making things: {} (more can be installed)\n", here.join(", ")) };
            programs + &said
        }));
        Probes { cwd: cwd.to_path_buf(), began, project, open, kept, says }
    }

    fn hear(&mut self, (fact, line): Said, said: &mut Vec<Said>) {
        self.open.retain(|f| *f != fact);
        if !line.is_empty() && !self.kept.contains(&(fact, line.clone())) {
            said.push((fact, line));
        }
    }
}

/// Branch, changes and last commit.
fn git(cwd: &Path, deadline: Instant) -> String {
    let (status, last) = std::thread::scope(|scope| {
        let last = scope.spawn(|| run(cwd, "git", &["log", "-1", "--format=%h %s"], deadline));
        (run(cwd, "git", &["status", "--porcelain=v1", "--branch"], deadline), last.join().ok().flatten())
    });
    let Some(status) = status else { return String::new() };
    let mut line = summarize_git_status(&status);
    if let Some(commit) = last.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        let commit: String = commit.chars().take(90).collect();
        line.push_str(&format!(" · last commit {commit}"));
    }
    format!("Git: {line}\n")
}

/// Run `program args` in `cwd` and return its stdout if it succeeds before
/// `deadline`; a probe still running at the deadline is killed.
fn run(cwd: &Path, program: &str, args: &[&str], deadline: Instant) -> Option<String> {
    // Out of time already (a zero budget, or a machine so busy the other
    // probes used it up): start nothing, rather than start and kill.
    if Instant::now() >= deadline {
        return None;
    }
    let mut command = match program {
        "git" => crate::security::gitcfg::command(cwd),
        _ => Command::new(meccha_sys::path::to_start(program)),
    };
    let mut child = command
        .args(args)
        .current_dir(cwd)
        // A status probe must never take git's index lock from the user.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read concurrently so a large output cannot fill the pipe and stall.
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.join().ok()?;
                return status.success().then(|| String::from_utf8_lossy(&out).into_owned());
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// What a manifest scan found: ecosystems, likely commands, and the
/// toolchain version probes worth running for them.
#[derive(Debug, Default, PartialEq)]
pub struct Project {
    pub kinds: Vec<String>,
    pub commands: Vec<String>,
    pub toolchains: Vec<(&'static str, &'static [&'static str])>,
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// Targets a Makefile defines, in file order (no pattern or special rules).
fn make_targets(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.starts_with(['\t', ' ', '#', '.']) {
            continue;
        }
        let Some((name, rest)) = line.split_once(':') else { continue };
        if rest.starts_with('=') {
            continue; // `X := value` is a variable
        }
        let name = name.trim();
        if !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
        {
            push_unique(&mut out, name.to_string());
        }
    }
    out
}

/// Scan `cwd`'s manifests (file reads only, no commands).
pub fn detect_project(cwd: &Path) -> Project {
    let mut p = Project::default();
    let has = |name: &str| cwd.join(name).exists();
    let read = |name: &str| std::fs::read_to_string(cwd.join(name)).unwrap_or_default();

    if has("Cargo.toml") {
        let workspace = read("Cargo.toml").lines().any(|l| l.trim() == "[workspace]");
        p.kinds.push(if workspace { "Rust (Cargo.toml, workspace)".into() } else { "Rust (Cargo.toml)".into() });
        p.commands.push("cargo build".into());
        p.commands.push(if workspace { "cargo test --workspace".into() } else { "cargo test".into() });
        p.toolchains.push(("cargo", &["--version"]));
    }
    if has("package.json") {
        let manager = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lockb") || has("bun.lock") {
            "bun"
        } else {
            "npm"
        };
        p.kinds.push(format!("Node (package.json, {manager})"));
        let scripts: Vec<String> = serde_json::from_str::<serde_json::Value>(&read("package.json"))
            .ok()
            .and_then(|v| v.get("scripts").and_then(|s| s.as_object()).map(|s| s.keys().cloned().collect()))
            .unwrap_or_default();
        for name in ["test", "build", "lint", "typecheck", "check", "dev", "start"] {
            if scripts.iter().any(|s| s == name) {
                let command = match (manager, name) {
                    ("npm", "test") | ("npm", "start") => format!("npm {name}"),
                    ("npm", _) | ("pnpm", _) | ("bun", _) => format!("{manager} run {name}"),
                    _ => format!("{manager} {name}"),
                };
                p.commands.push(command);
            }
        }
        p.toolchains.push(("node", &["--version"]));
    }
    let python = ["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pytest.ini", "tox.ini"];
    if let Some(manifest) = python.iter().find(|name| has(name)) {
        let runner = if has("uv.lock") {
            "uv run "
        } else if has("poetry.lock") {
            "poetry run "
        } else {
            ""
        };
        p.kinds.push(format!("Python ({manifest})"));
        let mentions_pytest = has("pytest.ini")
            || has("conftest.py")
            || ["pyproject.toml", "setup.cfg", "tox.ini", "requirements.txt", "requirements-dev.txt"]
                .iter()
                .any(|name| read(name).contains("pytest"));
        p.commands.push(if mentions_pytest {
            format!("{runner}pytest")
        } else {
            format!("{runner}python -m unittest")
        });
        p.toolchains.push(("python3", &["--version"]));
    }
    if has("go.mod") {
        p.kinds.push("Go (go.mod)".into());
        p.commands.push("go build ./...".into());
        p.commands.push("go test ./...".into());
        p.toolchains.push(("go", &["version"]));
    }
    for (file, kind, commands) in [
        ("pom.xml", "Java (pom.xml)", &["mvn test"][..]),
        ("build.gradle", "JVM (build.gradle)", &["./gradlew test"][..]),
        ("build.gradle.kts", "JVM (build.gradle.kts)", &["./gradlew test"][..]),
        ("mix.exs", "Elixir (mix.exs)", &["mix test"][..]),
        ("Gemfile", "Ruby (Gemfile)", &["bundle exec rake"][..]),
        ("composer.json", "PHP (composer.json)", &["composer test"][..]),
        ("deno.json", "Deno (deno.json)", &["deno test"][..]),
        ("CMakeLists.txt", "C/C++ (CMakeLists.txt)", &["cmake -B build && cmake --build build", "ctest --test-dir build"][..]),
        ("meson.build", "C/C++ (meson.build)", &["meson setup build && meson test -C build"][..]),
        ("justfile", "just (justfile)", &["just --list"][..]),
    ] {
        if has(file) {
            p.kinds.push(kind.to_string());
            for command in commands {
                push_unique(&mut p.commands, command.to_string());
            }
        }
    }
    if let Some(makefile) = ["GNUmakefile", "Makefile", "makefile"].iter().find(|name| has(name)) {
        p.kinds.push(format!("Make ({makefile})"));
        let targets = make_targets(&read(makefile));
        let common = ["test", "check", "build", "lint", "all"];
        for target in common.iter().filter(|t| targets.iter().any(|x| x == *t)) {
            push_unique(&mut p.commands, format!("make {target}"));
        }
        if targets.iter().all(|t| !common.contains(&t.as_str())) && !targets.is_empty() {
            let shown: Vec<&str> = targets.iter().take(6).map(String::as_str).collect();
            push_unique(&mut p.commands, format!("make ({})", shown.join(", ")));
        }
    }
    p
}

/// `branch main (ahead 1 of origin/main) · 2 modified, 1 untracked (a, b, c)`
/// from `git status --porcelain=v1 --branch`.
pub fn summarize_git_status(text: &str) -> String {
    let mut lines = text.lines();
    let head = lines.next().unwrap_or("").trim_start_matches("## ").trim();
    let branch = if let Some(rest) = head.strip_prefix("No commits yet on ") {
        format!("branch {rest} (no commits yet)")
    } else if head.starts_with("HEAD (no branch)") {
        "detached HEAD".to_string()
    } else {
        let (name, tracking) = match head.split_once("...") {
            Some((name, rest)) => (name, Some(rest)),
            None => (head, None),
        };
        let mut out = format!("branch {name}");
        if let Some(rest) = tracking {
            let (upstream, state) = match rest.split_once(' ') {
                Some((upstream, state)) => (upstream, state.trim_matches(['[', ']']).trim()),
                None => (rest, ""),
            };
            if !state.is_empty() {
                out.push_str(&format!(" ({state} of {upstream})"));
            }
        }
        out
    };
    let (mut staged, mut modified, mut untracked, mut conflicted) = (0, 0, 0, 0);
    let mut paths: Vec<&str> = Vec::new();
    for line in lines {
        if line.len() < 4 {
            continue;
        }
        let (x, y) = (line.as_bytes()[0], line.as_bytes()[1]);
        let path = line[3..].rsplit(" -> ").next().unwrap_or("");
        match (x, y) {
            (b'?', b'?') => untracked += 1,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => conflicted += 1,
            _ => {
                if x != b' ' {
                    staged += 1;
                }
                if y != b' ' {
                    modified += 1;
                }
            }
        }
        paths.push(path);
    }
    let mut counts = Vec::new();
    for (n, label) in [(conflicted, "conflicted"), (staged, "staged"), (modified, "modified"), (untracked, "untracked")] {
        if n > 0 {
            counts.push(format!("{n} {label}"));
        }
    }
    if counts.is_empty() {
        return format!("{branch} · clean");
    }
    let mut named: Vec<String> = paths.iter().take(MAX_CHANGED_PATHS).map(|p| p.to_string()).collect();
    if paths.len() > MAX_CHANGED_PATHS {
        named.push(format!("… +{}", paths.len() - MAX_CHANGED_PATHS));
    }
    format!("{branch} · {} ({})", counts.join(", "), named.join(", "))
}

/// Programs that make or work on things other than code. A model that is not
/// told they are here writes its own poor one, or thinks there is none.
const INSTRUMENTS: &[&str] = &[
    "blender", "godot", "godot4", "openscad", "freecad", "gimp", "krita", "inkscape", "magick", "convert", "aseprite", "ffmpeg", "sox", "audacity",
    "fluidsynth", "lilypond", "musescore", "csound", "sclang", "manim", "povray", "pandoc", "soffice", "typst", "lualatex", "xelatex", "dot",
    "gnuplot", "octave", "julia", "R", "sage", "gmsh", "ngspice", "kicad-cli", "qgis", "comfy", "sd-cli", "piper", "whisper-cli", "ollama", "llama-server",
    "hf", "docker", "podman", "xvfb-run",
];

/// The voice the person chose is there for whatever is made, not only for a
/// film of a window. A model that is not told takes a stranger's from the web.
fn voice() -> String {
    let set = crate::voice::settings::Settings::load().unwrap_or_default();
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").replace('\\', "/")).unwrap_or_else(|_| "meccha".into());
    spoken(&exe, mouth::speaker(&set).map(|s| s.name), natural::installed(), natural::offer().bytes)
}

fn spoken(exe: &str, chosen: Option<&str>, there: bool, bytes: u64) -> String {
    let who = match chosen {
        Some(name) if there => format!("{name}, whom the person chose, for English, and this computer's voice for other languages"),
        Some(name) => format!("this computer's voice; {name}, much more like a person, comes with --download-voice ({} MB, ask first)", bytes.div_ceil(1_000_000)),
        None => "this computer's voice, as the person chose".to_string(),
    };
    format!("Your own voice, for anything that is to be heard: \"{exe}\" voice --say \"TEXT\" --out FILE.wav --json writes it and says when each sentence begins; Record speaks a film of the screen by itself. It is {who}. A note or a habit that names another voice does not change that; the person can.\n")
}

/// Which of `names` are in the folders of `path`, in order. Under Windows
/// the path also holds many Windows folders: asking them takes seconds, and
/// none has a program by its Linux name.
fn on_path(names: &[&str], path: &std::ffi::OsStr, deadline: Instant) -> Vec<String> {
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(path).filter(|d| !d.starts_with("/mnt")).collect();
    names.iter().filter(|n| Instant::now() < deadline && meccha_sys::path::find_program_in(n, &dirs).is_some()).map(|n| n.to_string()).collect()
}

/// The graphics cards, one a line: name, memory.
pub fn graphics(deadline: Instant) -> Option<String> {
    const ASK: &[&str] = &["--query-gpu=name,memory.total", "--format=csv,noheader"];
    let here = Path::new("/");
    // Linux on Windows keeps it where not every path leads.
    let program = ["nvidia-smi", "/usr/lib/wsl/lib/nvidia-smi"].into_iter().find_map(|p| run(here, p, ASK, deadline))?;
    let lines: Vec<&str> = program.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Whether the system shows a card, whoever made it and whether or not it
/// said its name in time.
fn has_card(root: &Path) -> bool {
    // Linux on Windows reaches it through the host's library.
    if root.join("dev/nvidia0").exists() || (root.join("dev/dxg").exists() && root.join("usr/lib/wsl/lib/libd3d12.so").exists()) {
        return true;
    }
    // A virtual one draws on the processor.
    const MADE_UP: &[&str] = &["virtio", "vmwgfx", "vgem", "vkms", "faux", "hyperv", "bochs", "qxl", "cirrus", "simple"];
    std::fs::read_dir(root.join("sys/class/drm")).is_ok_and(|d| d.flatten().any(|e| {
        e.file_name().to_string_lossy().starts_with("renderD")
            && std::fs::read_to_string(e.path().join("device/uevent")).is_ok_and(|u| u.lines().any(|l| l.strip_prefix("DRIVER=").is_some_and(|d| !MADE_UP.iter().any(|m| d.starts_with(m)))))
    }))
}

/// Processor count and memory, as numbers a choice of model or renderer
/// rests on.
fn machine() -> String {
    let cores = std::thread::available_parallelism().map(|n| format!("{n} processor threads")).unwrap_or_default();
    let memory = meccha_sys::machine::memory().map(|m| format!("{:.0} GB memory", m.total as f64 / 1_073_741_824.0));
    [Some(cores).filter(|c| !c.is_empty()), memory].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

fn top_level(cwd: &Path) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(cwd)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                return None;
            }
            let dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            Some(if dir { format!("{name}/") } else { name })
        })
        .collect();
    if names.is_empty() {
        return Some("(nothing yet)".to_string());
    }
    names.sort();
    let total = names.len();
    names.truncate(MAX_TOP_LEVEL);
    let mut out = names.join(", ");
    if total > MAX_TOP_LEVEL {
        out.push_str(&format!(", … +{} more", total - MAX_TOP_LEVEL));
    }
    Some(out)
}

/// The snapshot block, with every probe bounded by `budget`.
#[cfg(test)]
fn snapshot_at(cwd: &Path, budget: Duration, stamp: &str) -> String {
    told(Probes::start(cwd, budget, None), budget, stamp).text
}

/// What the probes have said `budget` after they began; all of it as soon as
/// the last one has spoken.
fn told(mut probes: Probes, budget: Duration, stamp: &str) -> Snapshot {
    let deadline = probes.began + budget;
    let mut said = Vec::new();
    while probes.open.iter().any(|fact| !probes.kept.iter().any(|(known, _)| known == fact)) {
        match probes.says.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(one) => probes.hear(one, &mut said),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => probes.open.clear(),
        }
    }
    let line = |fact: Fact| said.iter().chain(&probes.kept).find(|(f, _)| *f == fact).map(|(_, line)| line.as_str()).unwrap_or("");
    let (cwd, project) = (&probes.cwd, &probes.project);
    let mut out = format!(
        "{ENV_OPEN}\nSnapshot of the workspace when this session started ({stamp}). It is not refreshed: re-check anything that may have changed since.\n"
    );
    out.push_str(&format!("Working directory: {}\n", meccha_sys::path::shown(cwd)));
    out.push_str(line(Fact::Git));
    if !project.kinds.is_empty() {
        out.push_str(&format!("Project: {}\n", project.kinds.join(", ")));
    }
    if !project.commands.is_empty() {
        out.push_str(&format!("Likely build/test commands: {}\n", project.commands.join(" · ")));
    }
    out.push_str(line(Fact::Toolchains));
    // Meccha often runs in WSL or on a server for a person at a normal
    // desktop, so this says what cannot be done from here, not that there is
    // no screen.
    let mut machine = machine();
    if !machine.is_empty() {
        // Found out by a program that failed, each of these costs a step.
        if cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].iter().all(|v| std::env::var_os(v).is_none_or(|v| v.is_empty())) {
            let none = (!probes.open.contains(&Fact::Graphics) || probes.kept.iter().any(|(f, _)| *f == Fact::Graphics)) && line(Fact::Graphics).is_empty();
            machine.push_str(if none { ", no graphics card, and no window can be opened from here" } else { ", and no window can be opened from here" });
        }
        out.push_str(&format!("Machine: {machine}\n"));
    }
    out.push_str(line(Fact::Graphics));
    out.push_str(line(Fact::Instruments));
    if let Some(entries) = top_level(cwd) {
        out.push_str(&format!("Top level: {entries}\n"));
    }
    out.push_str(ENV_CLOSE);
    Snapshot { text: out, probes, since: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_known_by_its_device_and_a_made_up_one_is_none() {
        let root = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        assert!(!has_card(root.path()));
        put("sys/class/drm/card0/device/uevent", "DRIVER=amdgpu\n");
        put("sys/class/drm/renderD128/device/uevent", "DRIVER=virtio-pci\n");
        assert!(!has_card(root.path()));
        put("sys/class/drm/renderD129/device/uevent", "DRIVER=amdgpu\nPCI_ID=1002:73BF\n");
        assert!(has_card(root.path()));
        std::fs::remove_dir_all(root.path().join("sys")).unwrap();
        put("dev/dxg", "");
        assert!(!has_card(root.path()));
        put("usr/lib/wsl/lib/libd3d12.so", "");
        assert!(has_card(root.path()));
    }

    #[test]
    fn git_status_is_summarized_with_counts_and_paths() {
        let text = "## main...origin/main [ahead 2]\nM  src/a.rs\n M src/b.rs\nMM src/c.rs\n?? notes.txt\nR  old.rs -> new.rs\n";
        assert_eq!(
            summarize_git_status(text),
            "branch main (ahead 2 of origin/main) · 3 staged, 2 modified, 1 untracked (src/a.rs, src/b.rs, src/c.rs, notes.txt, new.rs)"
        );
        assert_eq!(summarize_git_status("## dev\n"), "branch dev · clean");
        assert_eq!(summarize_git_status("## No commits yet on main\n?? a\n"), "branch main (no commits yet) · 1 untracked (a)");
        let many: String = (0..12).map(|i| format!("?? f{i}\n")).collect();
        assert!(summarize_git_status(&format!("## x\n{many}")).ends_with("f7, … +4)"));
    }

    #[test]
    fn manifests_give_project_kinds_and_commands() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        std::fs::write(root.join("package.json"), r#"{"scripts": {"build": "tsc", "test": "vitest", "deploy": "x"}}"#).unwrap();
        std::fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::write(root.join("pyproject.toml"), "[tool.pytest.ini_options]\n").unwrap();
        std::fs::write(root.join("Makefile"), "CC := gcc\n.PHONY: test\nall: build\ntest:\n\tcargo test\n").unwrap();
        let p = detect_project(root);
        assert_eq!(
            p.kinds,
            vec!["Rust (Cargo.toml, workspace)", "Node (package.json, pnpm)", "Python (pyproject.toml)", "Make (Makefile)"]
        );
        assert_eq!(
            p.commands,
            vec!["cargo build", "cargo test --workspace", "pnpm run test", "pnpm run build", "pytest", "make test", "make all"]
        );
        assert_eq!(make_targets("x = 1\nfoo:\n%.o: %.c\nbar: foo\n"), vec!["foo", "bar"]);
        let npm = tempfile::tempdir().unwrap();
        std::fs::write(npm.path().join("package.json"), r#"{"scripts": {"test": "jest", "lint": "eslint"}}"#).unwrap();
        assert_eq!(detect_project(npm.path()).commands, vec!["npm test", "npm run lint"]);
        assert_eq!(detect_project(tempfile::tempdir().unwrap().path()), Project::default());
    }

    #[test]
    fn the_snapshot_is_deterministic_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("go.mod"), "module x\n").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git").args(args).current_dir(root).output().map(|o| o.status.success()).unwrap_or(false)
        };
        let has_git = git(&["init", "-q", "-b", "trunk"]);
        // Given the time to finish, every probe answers and the snapshot is
        // the same on every run. (The budget is an upper bound: this
        // returns as soon as the probes do.) Under the real budget a busy
        // machine may leave probes out; whether git answers in 300 ms is not
        // something a test can assert, so content is checked here.
        let unhurried = Duration::from_secs(120);
        let first = snapshot_at(root, unhurried, "T");
        assert!(first.starts_with(ENV_OPEN) && first.ends_with(ENV_CLOSE), "{first}");
        assert!(first.contains(&format!("Working directory: {}", meccha_sys::path::shown(root))), "{first}");
        assert!(first.contains("Project: Go (go.mod)"), "{first}");
        assert!(first.contains("Likely build/test commands: go build ./... · go test ./..."), "{first}");
        assert!(first.contains("Top level: go.mod, src/"), "{first}");
        assert!(!first.contains("no screen"), "{first}");
        if has_git {
            assert!(first.contains("Git: branch trunk (no commits yet) · 1 untracked (go.mod)"), "{first}");
        }
        assert_eq!(first, snapshot_at(root, unhurried, "T"));
        // Under the real budget, probes that did not answer in time are
        // left out and nothing else changes.
        let budgeted = snapshot_at(root, PROBE_BUDGET, "T");
        for line in budgeted.lines() {
            assert!(first.lines().any(|l| l == line), "{line:?} is not in the full snapshot:\n{first}");
        }
        // A zero budget starts no probe at all.
        let rushed = snapshot_at(root, Duration::ZERO, "T");
        assert!(!rushed.contains("Git:") && !rushed.contains("Toolchains:") && rushed.contains("Project: Go"), "{rushed}");
    }

    #[test]
    fn what_was_not_known_in_time_is_told_once_and_later() {
        let dir = tempfile::tempdir().unwrap();
        let (tell, says) = channel();
        let probes = Probes { cwd: dir.path().into(), began: Instant::now(), project: Project::default(), open: vec![Fact::Git, Fact::Toolchains, Fact::Graphics], kept: Vec::new(), says };
        tell.send((Fact::Graphics, String::new())).unwrap();
        let mut snapshot = told(probes, Duration::ZERO, "T");
        assert!(!snapshot.text.contains("Git:"), "{}", snapshot.text);
        tell.send((Fact::Toolchains, "Toolchains: go 1\n".into())).unwrap();
        assert_eq!(snapshot.late(), None, "one is still out");
        tell.send((Fact::Git, "Git: branch main\n".into())).unwrap();
        let late = snapshot.late().unwrap();
        assert!(late.contains("Git: branch main\nToolchains: go 1\n") && late.ends_with(ENV_CLOSE), "{late}");
        assert_eq!(snapshot.late(), None);
    }

    #[test]
    fn what_an_earlier_session_found_is_not_waited_for_and_only_a_change_is_told() {
        let (dir, keep) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let of_card = Kept::new(keep.path(), Fact::Graphics, ());
        assert_eq!(of_card.read(), None);
        of_card.write("Graphics card: old.\n");
        assert_eq!(of_card.read().as_deref(), Some("Graphics card: old.\n"));
        assert_eq!(Kept::new(keep.path(), Fact::Graphics, "another PATH").read(), None);
        let (tell, says) = channel();
        let kept = vec![(Fact::Graphics, of_card.read().unwrap()), (Fact::Toolchains, "Toolchains: go 1\n".to_string())];
        let probes = Probes { cwd: dir.path().into(), began: Instant::now(), project: Project::default(), open: vec![Fact::Toolchains, Fact::Graphics], kept, says };
        // Neither has answered, and nobody waits for them.
        let mut snapshot = told(probes, Duration::from_secs(600), "T");
        assert!(snapshot.text.contains("Graphics card: old.") && snapshot.text.contains("Toolchains: go 1"), "{}", snapshot.text);
        tell.send((Fact::Toolchains, "Toolchains: go 1\n".into())).unwrap();
        tell.send((Fact::Graphics, "Graphics card: new.\n".into())).unwrap();
        let late = snapshot.late().unwrap();
        assert!(late.contains("Graphics card: new.") && !late.contains("go 1"), "{late}");
    }

    #[test]
    fn programs_for_making_things_are_found_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
        std::fs::write(&program, "").unwrap();
        meccha_sys::fs::make_executable(&program).unwrap();
        std::fs::create_dir(dir.path().join("sox")).unwrap();
        let later = Instant::now() + Duration::from_secs(60);
        assert_eq!(on_path(&["blender", "ffmpeg", "sox"], dir.path().as_os_str(), later), ["ffmpeg"]);
        assert!(on_path(&["ffmpeg"], dir.path().as_os_str(), Instant::now()).is_empty());
    }

    #[test]
    fn a_probe_is_cut_off_at_the_deadline_and_none_starts_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        assert_eq!(run(dir.path(), "sleep", &["30"], started + Duration::from_millis(200)), None);
        // Killed at the deadline, not waited for: far below the 30 s it asked for.
        assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
        // Past the deadline nothing is started (this probe would leave a file).
        assert_eq!(run(dir.path(), "touch", &["started"], Instant::now()), None);
        std::thread::sleep(Duration::from_millis(200));
        assert!(!dir.path().join("started").exists());
        assert_eq!(run(dir.path(), "echo", &["hi"], Instant::now() + Duration::from_secs(60)).as_deref(), Some("hi\n"));
    }

    /// Somebody who makes a film by themselves has to know that they have a
    /// voice, whose it is, and what it takes where it is not there yet.
    #[test]
    fn the_work_is_told_that_it_has_a_voice() {
        let told = |chosen, there| spoken("C:/Program Files/m/meccha.exe", chosen, there, 72_400_000);
        let here = told(Some("Everly"), true);
        assert!(here.contains("\"C:/Program Files/m/meccha.exe\" voice --say") && here.contains("It is Everly, whom the person chose") && !here.contains("download"), "{here}");
        let missing = told(Some("Everly"), false);
        assert!(missing.contains("It is this computer's voice; Everly") && missing.contains("--download-voice (73 MB, ask first)"), "{missing}");
        let none = told(None, true);
        assert!(none.contains("It is this computer's voice, as the person chose") && !none.contains("Everly"), "{none}");
        assert!([here, missing, none].iter().all(|line| line.ends_with("the person can.\n") && line.matches('\n').count() == 1));
    }
}
