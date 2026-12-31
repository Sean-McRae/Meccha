//! Who draws the pages: the graphics card wherever there is one that works,
//! else the processor. Nobody is asked and nothing has to be set. On Linux a
//! way to the card is tried once with a browser of its own that draws one
//! dot, and what came of it is kept for this machine; everywhere else Chrome
//! finds the card itself.

use super::cdp::CdpClient;
use super::launch;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Processor,
    /// The way the system has for all programs, found by Chrome.
    Own,
    Vulkan,
    /// OpenGL without a window.
    Egl,
    /// The same through the Windows host's driver.
    Wsl,
}

const WSL_LIBS: &str = "/usr/lib/wsl/lib";
/// Until a try is given up, which says nothing: it takes one to three
/// seconds, on a busy machine many more. The next browser tries again.
const TRY: Duration = Duration::from_secs(20);
/// How long a browser that wants to start waits for one; then it draws on
/// the processor, and the try goes on beside it for the next.
const PATIENCE: Duration = Duration::from_secs(3);
/// What failed is tried again after this many seconds; where the machine went
/// down, after twice as many each time.
const AGAIN: u64 = 24 * 3600;

impl Way {
    pub fn args(self) -> &'static [&'static str] {
        match self {
            // Chrome has to be told to draw 3D in software: since it stopped
            // falling back to that by itself, a page gets no WebGL at all.
            Way::Processor => &["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
            Way::Own if cfg!(target_os = "macos") => &["--use-gl=angle", "--use-angle=metal", "--enable-gpu-rasterization", "--enable-zero-copy"],
            Way::Own => &["--enable-gpu-rasterization", "--enable-zero-copy"],
            Way::Vulkan => &["--use-gl=angle", "--use-angle=vulkan", "--disable-vulkan-surface", "--enable-gpu-rasterization", "--enable-zero-copy"],
            Way::Egl | Way::Wsl => &["--use-gl=angle", "--use-angle=gl-egl"],
        }
    }

    /// What the browser needs in its environment for it.
    pub fn env(self) -> Vec<(&'static str, OsString)> {
        if self != Way::Wsl {
            return Vec::new();
        }
        let mut libs = OsString::from(WSL_LIBS);
        if let Some(more) = std::env::var_os("LD_LIBRARY_PATH").filter(|m| !m.is_empty()) {
            libs.push(":");
            libs.push(more);
        }
        vec![("LD_LIBRARY_PATH", libs), ("GALLIUM_DRIVER", std::env::var_os("GALLIUM_DRIVER").unwrap_or_else(|| "d3d12".into()))]
    }
}

/// What was decided for this process.
static CHOSEN: Mutex<Option<Way>> = Mutex::new(None);

/// Said by the person, or known without a try.
pub(crate) fn given() -> Option<Way> {
    match std::env::var("MECCHA_BROWSER_GRAPHICS").as_deref() {
        Ok("software") => return Some(Way::Processor),
        Ok("card") if cfg!(target_os = "linux") => return Some(ways(Path::new("/")).first().copied().unwrap_or(Way::Vulkan)),
        _ => {}
    }
    (!cfg!(target_os = "linux")).then_some(Way::Own)
}

/// How pages are drawn, as far as it is known: the processor until a card
/// has shown that it works.
pub fn way() -> Way {
    given().or(*CHOSEN.lock().unwrap()).or_else(|| {
        let kept = read(&place()?);
        ways(Path::new("/")).into_iter().find(|w| kept.values().any(|k| k.way == format!("{w:?}") && matches!(k.state, State::Works | State::Starting)))
    }).unwrap_or(Way::Processor)
}

pub fn drawn_by_card() -> bool {
    way() != Way::Processor
}

/// The ways worth a try under `root`, the best first. None where the system
/// shows no card, so that nothing is tried there.
fn ways(root: &Path) -> Vec<Way> {
    let any = |dir: &str, is: fn(&str) -> bool| std::fs::read_dir(root.join(dir)).is_ok_and(|d| d.flatten().any(|e| is(&e.file_name().to_string_lossy())));
    if root.join("dev/dxg").exists() {
        return if any(&WSL_LIBS[1..], |n| n.starts_with("libd3d12.so")) { vec![Way::Wsl] } else { Vec::new() };
    }
    if !any("dev/dri", |n| n.starts_with("renderD")) {
        return Vec::new();
    }
    let vulkan = ["usr/share/vulkan/icd.d", "etc/vulkan/icd.d"].iter().any(|d| any(d, |n| !n.starts_with("lvp")));
    if vulkan { vec![Way::Vulkan, Way::Egl] } else { vec![Way::Egl] }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum State {
    Works,
    Fails,
    /// A try under way; left behind when the machine went down with it.
    Trying,
    /// The same of a browser that works by what is known.
    Starting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Kept {
    way: String,
    state: State,
    at: u64,
    /// The start of the machine it was in.
    boot: String,
    /// How often in a row the machine went down.
    #[serde(default)]
    downs: u32,
}

impl Kept {
    /// Begun, and the machine was started anew before it ended.
    fn cut_off(&self, boot: &str) -> bool {
        matches!(self.state, State::Trying | State::Starting) && self.boot != boot
    }
}

fn place() -> Option<PathBuf> {
    let dir = std::env::var_os("MECCHA_MACHINE_DIR").map(PathBuf::from).or_else(|| Some(dirs::cache_dir()?.join("meccha")))?;
    Some(dir.join("graphics.json"))
}

fn read(file: &Path) -> BTreeMap<String, Kept> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn keep(file: &Path, key: &str, way: Way, state: State) {
    let mut all = read(file);
    let boot = boot();
    let downs = all.get(key).map_or(0, |k| k.downs + k.cut_off(&boot) as u32);
    // Of one way only the newest: another browser or driver took its place.
    all.retain(|_, k| k.way != format!("{way:?}"));
    all.insert(key.to_string(), Kept { way: format!("{way:?}"), state, at: now(), boot, downs });
    write(file, &all);
}

/// As if it had never been tried.
fn forget(file: &Path, key: &str) {
    let mut all = read(file);
    all.remove(key);
    write(file, &all);
}

fn write(file: &Path, all: &BTreeMap<String, Kept>) {
    let new = file.with_extension(format!("{}.new", std::process::id()));
    let written = std::fs::File::create(&new).and_then(|mut f| {
        std::io::Write::write_all(&mut f, &serde_json::to_vec_pretty(all).unwrap_or_default())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&new, file)
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&new);
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn boot() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
}

/// The browser and the driver a result holds for.
fn key(way: Way, chrome: &Path) -> String {
    let stamp = |p: &Path| std::fs::metadata(p).ok().and_then(|m| Some(format!("{}:{}", m.len(), m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs()))).unwrap_or_default();
    let driver = match way {
        Way::Wsl => stamp(&Path::new(WSL_LIBS).join("libd3d12.so")),
        _ => format!("{} {}", stamp(Path::new("/usr/share/vulkan/icd.d")), std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim()),
    };
    // The person's own choice of driver, for this session or for good.
    let own = std::env::var("GALLIUM_DRIVER").unwrap_or_default();
    format!("{way:?} {} {} {driver} {own}", chrome.display(), stamp(chrome))
}

/// What is known of a way; `None`: try it.
fn known(kept: Option<&Kept>, now: u64, boot: &str) -> Option<bool> {
    let kept = kept?;
    // It may have been the card, or somebody just switched it off.
    if kept.cut_off(boot) {
        return (now.saturating_sub(kept.at) < AGAIN << kept.downs.min(9)).then_some(false);
    }
    match kept.state {
        State::Works | State::Starting => Some(true),
        State::Fails => (now.saturating_sub(kept.at) < AGAIN).then_some(false),
        // Whoever tried was stopped.
        State::Trying => None,
    }
}

/// Settle how the browser that starts now draws, trying the card if nothing
/// is known of it.
pub(crate) async fn settle(chrome: &Path) -> Way {
    if let Some(way) = given() {
        return way;
    }
    let ways = ways(Path::new("/"));
    let way = match place() {
        Some(file) if !ways.is_empty() => {
            let chrome = chrome.to_path_buf();
            let found = tokio::spawn(async move { first_working(&ways, &chrome, &file, &|way| Box::pin(draws(&chrome, way))).await });
            tokio::time::timeout(PATIENCE, found).await.ok().and_then(|w| w.ok()).unwrap_or(Way::Processor)
        }
        _ => Way::Processor,
    };
    *CHOSEN.lock().unwrap() = Some(way);
    way
}

/// `None`: it did not come to an end.
type Try<'a> = &'a (dyn Fn(Way) -> futures_util::future::BoxFuture<'a, Option<bool>> + Sync);

async fn first_working(ways: &[Way], chrome: &Path, file: &Path, tries: Try<'_>) -> Way {
    for way in ways.iter().copied() {
        let key = key(way, chrome);
        let look = || known(read(file).get(&key), now(), &boot());
        if let Some(works) = look() {
            if works { return way } else { continue }
        }
        // One at a time on this machine; whoever comes second takes the processor.
        let lock = file.parent().and_then(|d| std::fs::create_dir_all(d).ok()).and_then(|_| {
            std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(file.with_extension("lock")).ok()
        });
        let Some(_one) = lock.filter(|f| meccha_sys::fs::try_lock(f).is_ok()) else { return Way::Processor };
        keep(file, &key, way, State::Trying);
        let works = tries(way).await;
        match works {
            Some(true) => {
                keep(file, &key, way, State::Works);
                return way;
            }
            Some(false) => keep(file, &key, way, State::Fails),
            None => forget(file, &key),
        }
    }
    Way::Processor
}

/// A browser is about to start this way.
pub(crate) fn starting(way: Way, chrome: &Path) {
    note(way, chrome, State::Starting);
}

/// It started, and the machine lives.
pub(crate) fn works(way: Way, chrome: &Path) {
    if let Some(file) = place().filter(|f| read(f).get(&key(way, chrome)).is_some_and(|k| k.downs > 0)) {
        forget(&file, &key(way, chrome));
    }
    note(way, chrome, State::Works);
}

/// It did not start.
pub(crate) fn failed(way: Way, chrome: &Path) {
    note(way, chrome, State::Fails);
    *CHOSEN.lock().unwrap() = Some(Way::Processor);
}

fn note(way: Way, chrome: &Path, state: State) {
    if let Some(file) = place().filter(|_| given().is_none() && way != Way::Processor) {
        keep(&file, &key(way, chrome), way, state);
    }
}

/// It started: ask it who draws. If that is not the card after all, the next
/// one starts on the processor.
pub(crate) fn watch(way: Way, chrome: &Path, cdp: &CdpClient) {
    if given().is_some() || way == Way::Processor {
        return;
    }
    let (cdp, chrome) = (cdp.clone(), chrome.to_path_buf());
    tokio::spawn(async move {
        let info = cdp.send_timeout("SystemInfo.getInfo", Value::Null, None, Duration::from_secs(60)).await;
        match info.as_ref().map(|i| i["gpu"]["auxAttributes"]["glRenderer"].as_str().unwrap_or("")) {
            Ok(by) if !is_card(by) => failed(way, &chrome),
            // Closed before it could say: nothing against the card.
            _ => works(way, &chrome),
        }
    });
}

/// Whether what draws calls itself something other than a program.
fn is_card(name: &str) -> bool {
    let name = name.to_lowercase();
    !name.is_empty() && !["swiftshader", "llvmpipe", "softpipe", "lavapipe", "software", "basic render"].iter().any(|s| name.contains(s))
}

/// One dot of a known color, read back, and who drew it.
const DOT: &str = "(()=>{const g=document.createElement('canvas').getContext('webgl');if(!g)return null;const e=g.getExtension('WEBGL_debug_renderer_info'),p=new Uint8Array(4);g.clearColor(1,0,1,1);g.clear(g.COLOR_BUFFER_BIT);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,p);return {by:String(g.getParameter(e?e.UNMASKED_RENDERER_WEBGL:g.RENDERER)),dot:[...p]}})()";

async fn draws(chrome: &Path, way: Way) -> Option<bool> {
    let Ok(profile) = launch::prepare_profile(&launch::ProfileMode::Fresh, true) else { return None };
    let mut args: Vec<String> = ["--headless=new", "--no-sandbox", "--disable-dev-shm-usage", "--no-first-run", "--ignore-gpu-blocklist"].iter().chain(way.args()).map(|a| a.to_string()).collect();
    args.push(format!("--user-data-dir={}", profile.path.display()));
    let mut good = None;
    if let Ok(mut spawned) = launch::spawn_chrome(chrome, &args, way, None) {
        launch::register_spawned(spawned.pid, Some(profile.path.clone()));
        let cdp = CdpClient::connect_with_timeout(spawned.from_chrome, spawned.to_chrome, TRY);
        good = tokio::time::timeout(TRY, dot(&cdp)).await.ok().map(|v| v.is_some_and(|v| v["dot"] == json!([255, 0, 255, 255]) && is_card(v["by"].as_str().unwrap_or(""))));
        launch::kill_group(spawned.pid);
        let _ = spawned.child.wait().await;
        launch::unregister_spawned(spawned.pid);
    }
    let _ = meccha_sys::fs::remove_dir_all(&profile.path);
    good
}

async fn dot(cdp: &CdpClient) -> Option<Value> {
    let page = loop {
        let all = cdp.send("Target.getTargets", Value::Null, None).await.ok()?;
        if let Some(id) = all["targetInfos"].as_array()?.iter().find(|t| t["type"] == "page").and_then(|t| t["targetId"].as_str()) {
            break id.to_string();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let session = cdp.send("Target.attachToTarget", json!({"targetId": page, "flatten": true}), None).await.ok()?;
    let said = cdp.send("Runtime.evaluate", json!({"expression": DOT, "returnByValue": true}), session["sessionId"].as_str()).await.ok()?;
    Some(said["result"]["value"].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_is_looked_for_only_where_the_system_shows_one() {
        let root = tempfile::tempdir().unwrap();
        let put = |path: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        };
        assert_eq!(ways(root.path()), []);
        put("dev/dri/card0");
        put("usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
        assert_eq!(ways(root.path()), []);
        put("dev/dri/renderD128");
        assert_eq!(ways(root.path()), [Way::Egl]);
        put("usr/share/vulkan/icd.d/radeon_icd.x86_64.json");
        assert_eq!(ways(root.path()), [Way::Vulkan, Way::Egl]);
        // Linux on Windows: only through the host's own library.
        put("dev/dxg");
        assert_eq!(ways(root.path()), []);
        put("usr/lib/wsl/lib/libd3d12.so");
        assert_eq!(ways(root.path()), [Way::Wsl]);
        assert!(is_card("ANGLE (NVIDIA GeForce RTX 2080)") && !is_card("") && !is_card("ANGLE (Mesa, llvmpipe (LLVM 15.0.7, 256 bits))") && !is_card("SwiftShader Device (Subzero)"));
    }

    async fn run_of(tried: &Mutex<Vec<Way>>, file: &Path, chrome: &Path, works: Option<&'static [Way]>) -> (Way, Vec<Way>) {
        let tries = |way: Way| -> futures_util::future::BoxFuture<'_, Option<bool>> {
            Box::pin(async move {
                tried.lock().unwrap().push(way);
                works.map(|w| w.contains(&way))
            })
        };
        let way = first_working(&[Way::Vulkan, Way::Egl], chrome, file, &tries).await;
        (way, std::mem::take(&mut *tried.lock().unwrap()))
    }

    #[tokio::test]
    async fn a_way_is_tried_once_and_seldom_again_where_the_machine_went_down() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("machine/graphics.json");
        let tried = Mutex::new(Vec::new());
        let chrome = Path::new("/no/chrome");
        let run = |works: &'static [Way]| run_of(&tried, &file, chrome, Some(works));
        // No answer in time is no answer: nothing is kept, the next one tries again.
        assert_eq!(run_of(&tried, &file, chrome, None).await, (Way::Processor, vec![Way::Vulkan, Way::Egl]));
        assert!(read(&file).is_empty());

        assert_eq!(run(&[Way::Egl]).await, (Way::Egl, vec![Way::Vulkan, Way::Egl]));
        assert_eq!(run(&[]).await, (Way::Egl, vec![]), "known by now");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(run(&[]).await, (Way::Processor, vec![Way::Vulkan, Way::Egl]));
        assert_eq!(run(&[Way::Vulkan]).await, (Way::Processor, vec![]), "not again the same day");
        // Somebody else is trying: no waiting.
        std::fs::remove_file(&file).unwrap();
        let other = std::fs::File::create(file.with_extension("lock")).unwrap();
        meccha_sys::fs::try_lock(&other).unwrap();
        assert_eq!(run(&[Way::Vulkan]).await, (Way::Processor, vec![]));

        let kept = |state, at, boot: &str| Kept { way: "Egl".into(), state, at, boot: boot.into(), downs: 0 };
        let says = |k: Kept| known(Some(&k), 1_000_000, "today");
        assert_eq!(says(kept(State::Works, 0, "before")), Some(true));
        assert_eq!(says(kept(State::Fails, 1_000_000 - AGAIN, "today")), None);
        assert_eq!(says(kept(State::Trying, 999_999, "today")), None, "only the program was stopped");
        for state in [State::Trying, State::Starting] {
            assert_eq!(says(kept(state, 999_999, "before")), Some(false), "the machine went down with it");
            assert_eq!(says(kept(state, 1_000_000 - AGAIN, "before")), None, "no lasting no");
            assert_eq!(says(Kept { downs: 1, ..kept(state, 1_000_000 - AGAIN, "before") }), Some(false), "longer the second time");
        }
        assert_eq!(says(kept(State::Starting, 0, "today")), Some(true));
        std::fs::remove_file(&file).ok();
        write(&file, &BTreeMap::from([("k".to_string(), kept(State::Trying, 0, "before"))]));
        keep(&file, "k", Way::Egl, State::Trying);
        assert_eq!(read(&file)["k"].downs, 1);
        keep(&file, "k", Way::Egl, State::Works);
        assert_eq!(read(&file)["k"].downs, 1, "a try that went well does not wipe it out, a browser does");
    }
}
