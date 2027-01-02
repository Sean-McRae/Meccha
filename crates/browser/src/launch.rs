//! Finding, configuring and starting Chrome.
//!
//! Everything here is the browser's start sequence (`start()`,
//! `_detect_chrome`, `_default_headless`, `STEALTH_ARGS`) and the engine it
//! ran on (browser-use 0.13.11, `BrowserProfile.get_args`), so a page sees
//! the same browser it saw under the contract:
//!
//! - **Binary**: `MECCHA_BROWSER_CHROME_PATH`, then the config file's
//!   `browser.chrome_path`, then `PATH` (`google-chrome`,
//!   `google-chrome-stable`, `chromium`, `chromium-browser`, `chrome`), then
//!   the macOS/Windows install locations, then Playwright's browser cache
//!   (newest revision first), then a Chrome for Testing that
//!   [`download_chrome_for_testing`] fetched into Meccha's config dir.
//!   Real Google Chrome first, on purpose: the contract found it load-bearing for
//!   stealth (Widevine, codecs, `userAgentData` brands).
//! - **Headless**: `MECCHA_BROWSER_HEADLESS`, then `browser.headless`; otherwise
//!   visible on macOS and Windows, and on Linux headless exactly when
//!   neither `DISPLAY` nor `WAYLAND_DISPLAY` is set.
//! - **Flags**: browser-use's defaults plus the contract's `STEALTH_ARGS`, merged and
//!   de-duplicated the way browser-use does it, then
//!   `MECCHA_BROWSER_EXTRA_CHROME_ARGS` (`;`-separated) and `browser.extra_args`.
//!   Headless runs get `--screen-info={1920x1080}` and a user agent without
//!   the `HeadlessChrome` token, rebuilt from the binary's real version.
//! - **Profile**: with `MECCHA_BROWSER_PROFILE_DIR` (or `browser.profile_dir`) the
//!   profile is persistent at `<dir>/browser-use-user-data-dir-persistent`
//!   (the same subdirectory the contract uses, so the two can share a login). Without
//!   it a session with a person at it keeps one of its own ([`super::kept`]),
//!   and every other launch gets a temporary profile, removed at shutdown;
//!   ones left behind by a Meccha process that no longer exists are swept on
//!   the next launch.
//! - **Cursor**: a visible window shows where the agent points and types
//!   ([`super::cursor`]); `MECCHA_BROWSER_CURSOR=0` or `browser.cursor: false`
//!   turns it off.
//! - **Data dir**: `MECCHA_BROWSER_DATA_DIR` (or `browser.data_dir`), default
//!   a private folder per process, `<tmp>/meccha-browser-<pid>-<random>`:
//!   downloads, HAR, screenshots, uploads. Only the memory store outlives it,
//!   in `<tmp>/meccha-browser`.
//!
//! The transport is `--remote-debugging-pipe` (no port, nothing listening):
//! the child's fd 3 is our command pipe and fd 4 its answer pipe. Chrome is
//! started in its own process group so its helpers die with it; only that
//! group is ever signalled.

use super::cft;
use super::error::{BrowserError, Result};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use super::cft::download_chrome_for_testing;
pub use super::graphics::drawn_by_card;
use super::graphics::Way;

/// The contract's own flags (`STEALTH_ARGS`), in order, and how pages are drawn.
pub fn stealth_args(way: Way) -> Vec<String> {
    let mut args = vec![
        "--no-sandbox",
        "--disable-dev-shm-usage",
        "--disable-blink-features=AutomationControlled",
        "--ignore-certificate-errors",
    ];
    // Not on Windows, where Chrome falls back to software by itself. Told to use
    // the graphics path without a real card it took up to 1000 ms for a picture
    // of a page at rest instead of 42, and drew 2D seven times slower; 3D was the
    // same (Chrome 159, December 2026). A card Chrome trusts is used either way.
    if !cfg!(windows) || std::env::var("MECCHA_BROWSER_GRAPHICS").is_ok() {
        args.push("--ignore-gpu-blocklist");
    }
    args.extend_from_slice(way.args());
    args.into_iter().map(str::to_string).collect()
}

/// browser-use's `CHROME_DISABLED_COMPONENTS` (joined into one
/// `--disable-features=`).
pub const CHROME_DISABLED_COMPONENTS: &[&str] = &[
    "AcceptCHFrame",
    "AutoExpandDetailsElement",
    "AvoidUnnecessaryBeforeUnloadCheckSync",
    "CertificateTransparencyComponentUpdater",
    "DestroyProfileOnBrowserClose",
    "DialMediaRouteProvider",
    "ExtensionManifestV2Disabled",
    "GlobalMediaControls",
    "HttpsUpgrades",
    "ImprovedCookieControls",
    "LazyFrameLoading",
    "LensOverlay",
    "MediaRouter",
    "PaintHolding",
    "ThirdPartyStoragePartitioning",
    "Translate",
    "AutomationControlled",
    "BackForwardCache",
    "OptimizationHints",
    "ProcessPerSiteUpToMainFrameThreshold",
    "InterestFeedContentSuggestions",
    "CalculateNativeWinOcclusion",
    "HeavyAdPrivacyMitigations",
    "PrivacySandboxSettings4",
    "AutofillServerCommunication",
    "CrashReporting",
    "OverscrollHistoryNavigation",
    "InfiniteSessionRestore",
    "ExtensionDisableUnsupportedDeveloper",
    "ExtensionManifestV2Unsupported",
];

/// browser-use's `CHROME_DEFAULT_ARGS`, minus the trailing
/// `--disable-features` (built from [`CHROME_DISABLED_COMPONENTS`]).
pub const CHROME_DEFAULT_ARGS: &[&str] = &[
    "--disable-field-trial-config",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-back-forward-cache",
    "--disable-breakpad",
    "--disable-client-side-phishing-detection",
    "--disable-component-update",
    "--no-default-browser-check",
    "--disable-dev-shm-usage",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-renderer-backgrounding",
    "--metrics-recording-only",
    "--no-first-run",
    "--no-service-autorun",
    "--export-tagged-pdf",
    "--disable-search-engine-choice-screen",
    "--unsafely-disable-devtools-self-xss-warnings",
    "--enable-features=NetworkService,NetworkServiceInProcess",
    "--enable-network-information-downlink-max",
    "--disable-sync",
    "--allow-legacy-extension-manifests",
    "--allow-pre-commit-input",
    "--disable-blink-features=AutomationControlled",
    "--install-autogenerated-theme=0,0,0",
    "--log-level=2",
    "--disable-focus-on-load",
    "--disable-window-activation",
    "--generate-pdf-document-outline",
    "--no-pings",
    "--ash-no-nudges",
    "--disable-infobars",
    "--simulate-outdated-no-au=\"Tue, 31 Dec 2099 23:59:59 GMT\"",
    "--hide-crash-restore-bubble",
    "--suppress-message-center-popups",
    "--disable-domain-reliability",
    "--disable-datasaver-prompt",
    "--disable-speech-synthesis-api",
    "--disable-speech-api",
    "--disable-print-preview",
    "--safebrowsing-disable-auto-update",
    "--disable-external-intent-requests",
    "--disable-desktop-notifications",
    "--noerrdialogs",
    "--silent-debugger-extension-api",
    "--disable-extensions-http-throttling",
    "--extensions-on-chrome-urls",
    "--disable-default-apps",
];

/// browser-use's `CHROME_HEADLESS_ARGS`.
pub const CHROME_HEADLESS_ARGS: &[&str] = &["--headless=new"];

/// browser-use's `CHROME_DOCKER_ARGS` (added inside a container).
pub const CHROME_DOCKER_ARGS: &[&str] = &[
    "--no-sandbox",
    "--disable-gpu-sandbox",
    "--disable-setuid-sandbox",
    "--disable-dev-shm-usage",
    "--no-xshm",
    "--no-zygote",
    "--disable-site-isolation-trials",
];

/// The contract's `_WINDOW_GEOMETRY_STEALTH_JS`: makes `outerWidth/outerHeight`
/// report a believable window around the emulated viewport (unpatched,
/// outer < inner, a clean automation tell). Installed on every page with
/// `Page.addScriptToEvaluateOnNewDocument`.
pub const WINDOW_GEOMETRY_STEALTH_JS: &str = r#"
(() => {
  const widthDelta = 0;
  const heightDelta = 87;
  try {
    Object.defineProperty(window, 'outerWidth', { get: () => window.innerWidth + widthDelta, configurable: true });
    Object.defineProperty(window, 'outerHeight', { get: () => window.innerHeight + heightDelta, configurable: true });
  } catch (e) {}
})();
"#;

/// The persistent profile's subdirectory under `MECCHA_BROWSER_PROFILE_DIR`
/// (identical to the contract's, so a profile dir can be shared with it).
pub const PERSISTENT_SUBDIR: &str = "browser-use-user-data-dir-persistent";

/// Prefix of the temporary profiles Meccha owns:
/// `<tmp>/browser-use-user-data-dir-meccha-<meccha pid>-<random>`.
pub const OWNED_PROFILE_PREFIX: &str = "browser-use-user-data-dir-meccha-";

/// The contract's viewport.
pub const DEFAULT_VIEWPORT: (u32, u32) = (1280, 800);

/// The height of Chrome's own bars, as [`WINDOW_GEOMETRY_STEALTH_JS`] reports it.
const WINDOW_FRAME: u32 = 87;

/// Where Chrome's profile lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileMode {
    /// This exact user data dir, kept across launches (cookies, logins).
    Persistent(PathBuf),
    /// The one Meccha keeps, where it was told to keep one and it is free
    /// ([`super::kept`]); else a fresh directory per launch, removed at
    /// shutdown.
    Temporary,
    /// A fresh directory per launch whatever is kept: signed in nowhere.
    Fresh,
}

/// An upstream proxy (`--proxy-server`). Credentials are carried for the
/// network layer (CDP `Fetch.authRequired`); Chrome flags cannot hold them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub server: String,
    pub bypass: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxyConfig {
    /// A URL string or `{server, bypass?, username?, password?}` (the contract's
    /// `proxy` shapes). Empty or null means no proxy.
    pub fn from_value(v: &Value) -> Option<ProxyConfig> {
        match v {
            Value::String(s) if !s.trim().is_empty() => Some(ProxyConfig {
                server: s.trim().to_string(),
                ..Default::default()
            }),
            Value::Object(m) => {
                let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
                let server = s("server").filter(|x| !x.trim().is_empty())?;
                Some(ProxyConfig {
                    server,
                    bypass: s("bypass"),
                    username: s("username"),
                    password: s("password"),
                })
            }
            _ => None,
        }
    }
}

/// Everything needed to start a browser. Build with
/// [`LaunchConfig::from_env`] (environment + config file) or by hand.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Explicit binary; `None` searches (see [`find_chrome`]).
    pub chrome_path: Option<PathBuf>,
    /// Explicit mode; `None` decides from the display (see [`resolve_headless`]).
    pub headless: Option<bool>,
    pub profile: ProfileMode,
    /// HAR, screenshots, downloads, uploads.
    pub data_dir: PathBuf,
    /// Appended after the built-in flags (later flags win).
    pub extra_args: Vec<String>,
    /// Overrides the browser's own user agent.
    pub user_agent: Option<String>,
    pub proxy: Option<ProxyConfig>,
    /// Emulated viewport for every page; `None` leaves the window's own.
    pub viewport: Option<(u32, u32)>,
    /// Scripts run in every page before its own scripts (after the built-in
    /// window-geometry patch).
    pub init_scripts: Vec<String>,
    /// A Chrome that does nothing for ten times this long, before its first
    /// answer, is stuck. One that works is waited for.
    pub launch_timeout: Duration,
    /// Default deadline of each CDP command.
    pub command_timeout: Duration,
    /// The contract's `MECCHA_BROWSER_ENGINE_XORIGIN`: whether DOM indexing descends into
    /// cross-origin frames itself (read by the DOM layer). Default true.
    pub engine_cross_origin: bool,
    /// Load browser-use's three default extensions (uBlock Origin Lite, I
    /// still don't care about cookies, Force Background Tab), downloading
    /// them into browser-use's cache on first use. Default on, like
    /// browser-use; `BROWSER_USE_DISABLE_EXTENSIONS=1` turns it off.
    pub extensions: bool,
    /// An extension answers cookie banners by itself, accepting where that is
    /// the quickest way past one. Off: the agent answers those it meets.
    pub cookie_banners: bool,
    /// Where the extensions are cached (browser-use's
    /// `BROWSER_USE_EXTENSIONS_DIR`, see `extensions::cache_dir`).
    pub extension_cache: PathBuf,
    /// The contract installs the window-geometry script and focus emulation on the
    /// tab focused at start only; `true` applies them to every tab.
    pub stealth_all_tabs: bool,
    /// The cursor drawn over a visible window (see [`super::cursor`]).
    pub cursor: super::cursor::Show,
    /// For work Meccha does by itself: pages see that a program drives this
    /// browser, and the person's kept logins stay out of it.
    pub plain: bool,
    /// One beside the browser the work is done in: opened only where the
    /// machine has memory for it.
    pub further: bool,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        LaunchConfig {
            chrome_path: None,
            headless: None,
            profile: ProfileMode::Temporary,
            data_dir: default_data_dir(),
            extra_args: Vec::new(),
            user_agent: None,
            proxy: None,
            viewport: Some(DEFAULT_VIEWPORT),
            init_scripts: Vec::new(),
            launch_timeout: Duration::from_secs(30),
            command_timeout: super::cdp::DEFAULT_COMMAND_TIMEOUT,
            engine_cross_origin: true,
            extensions: true,
            cookie_banners: false,
            extension_cache: super::extensions::cache_dir(),
            stealth_all_tabs: false,
            cursor: super::cursor::Show::Visible,
            plain: false,
            further: false,
        }
    }
}

/// `<tmp>/meccha-browser`: what outlives a session when no data dir is set
/// (the memory store).
pub fn shared_data_dir() -> PathBuf {
    std::env::temp_dir().join("meccha-browser")
}

/// `<tmp>/meccha-browser-<pid>-<random>`: this process's own pictures and
/// downloads. Named once, created by the first that writes there.
pub fn default_data_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let own: String = (0..8).map(|_| char::from(rand::random_range(b'a'..=b'z'))).collect();
        shared_data_dir().with_file_name(format!("{OWN_DATA_PREFIX}{}-{own}", std::process::id()))
    })
    .clone()
}

const OWN_DATA_PREFIX: &str = "meccha-browser-";
/// How long what a finished session left behind is kept.
const DATA_KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// Create `dir` and what is missing above it for this user alone: pages,
/// pictures and downloads are nobody else's business.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(above) = dir.parent().filter(|d| !d.as_os_str().is_empty()) {
        create_private_dir(above)?;
    }
    match meccha_sys::fs::mkdir_private(dir) {
        Err(e) if !(e.kind() == std::io::ErrorKind::AlreadyExists && dir.is_dir()) => Err(e),
        _ => Ok(()),
    }
}

/// Remove what sessions long over left in `tmp`, but for files the user had
/// them download.
fn sweep_old_data(tmp: &Path, kept: Duration) {
    for e in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let pid = name.strip_prefix(OWN_DATA_PREFIX).and_then(|r| r.split('-').next()?.parse::<u32>().ok());
        let old = || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a > kept));
        if !pid.is_some_and(|p| !pid_alive(p)) || !old() {
            continue;
        }
        for f in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
            if f.file_name() != "downloads" {
                let _ = if f.path().is_dir() { std::fs::remove_dir_all(f.path()) } else { std::fs::remove_file(f.path()) };
            }
        }
        // Only when they are empty.
        let _ = std::fs::remove_dir(e.path().join("downloads"));
        let _ = std::fs::remove_dir(e.path());
    }
}

/// The contract's `MECCHA_BROWSER_HEADLESS` test: `strip().lower() in ('1','true','yes')`.
fn env_true(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// browser-use's `BROWSER_USE_CDP_TIMEOUT_S`: finite and positive, else 60 s.
pub fn cdp_timeout_from(raw: Option<&str>) -> Duration {
    raw.and_then(|r| r.trim().parse::<f64>().ok())
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(Duration::from_secs_f64)
        .unwrap_or(super::cdp::DEFAULT_COMMAND_TIMEOUT)
}

/// browser-use's extensions default: on unless `BROWSER_USE_DISABLE_EXTENSIONS`
/// is set to something other than `0/false/no/off/''`.
pub fn extensions_enabled_from(raw: Option<&str>) -> bool {
    match raw {
        None => true,
        Some(v) => matches!(v.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off" | ""),
    }
}

impl LaunchConfig {
    /// The environment (the contract's variable names) over the config file's
    /// `browser` block over the defaults.
    pub fn from_env() -> LaunchConfig {
        let file = crate::host::settings();
        Self::from_sources(|k| std::env::var(k).ok(), file.as_ref())
    }

    /// [`LaunchConfig::from_env`] with the sources supplied. `browser` is the
    /// config file's `browser` object:
    /// `{chrome_path, headless, profile_dir, data_dir, extra_args,
    ///   user_agent, proxy, viewport: {width, height}, command_timeout_secs,
    ///   launch_timeout_secs, cursor, extensions, cookie_banners}`.
    #[allow(clippy::field_reassign_with_default)] // reads top to bottom as precedence
    pub fn from_sources(env: impl Fn(&str) -> Option<String>, browser: Option<&Value>) -> Self {
        let raw_env = &env;
        let env = |k: &str| raw_env(k).filter(|v| !v.trim().is_empty());
        let empty = Value::Null;
        let file = browser.unwrap_or(&empty);
        let text = |k: &str| {
            file.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let mut cfg = LaunchConfig::default();
        cfg.chrome_path = env("MECCHA_BROWSER_CHROME_PATH")
            .or_else(|| text("chrome_path"))
            .map(PathBuf::from);
        // Present, even empty, counts (`is not None`).
        cfg.headless = raw_env("MECCHA_BROWSER_HEADLESS")
            .map(|v| env_true(&v))
            .or_else(|| file.get("headless").and_then(Value::as_bool));
        if let Some(d) = env("MECCHA_BROWSER_DATA_DIR").or_else(|| text("data_dir")) {
            cfg.data_dir = PathBuf::from(d);
        }
        if let Some(d) = env("MECCHA_BROWSER_PROFILE_DIR").or_else(|| text("profile_dir")) {
            cfg.profile = ProfileMode::Persistent(PathBuf::from(d).join(PERSISTENT_SUBDIR));
        }
        if let Some(extra) = env("MECCHA_BROWSER_EXTRA_CHROME_ARGS") {
            cfg.extra_args.extend(
                extra
                    .split(';')
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map(str::to_string),
            );
        }
        if let Some(list) = file.get("extra_args").and_then(Value::as_array) {
            cfg.extra_args
                .extend(list.iter().filter_map(Value::as_str).map(str::to_string));
        }
        cfg.user_agent = env("MECCHA_BROWSER_USER_AGENT").or_else(|| text("user_agent"));
        cfg.proxy = match env("MECCHA_BROWSER_PROXY") {
            Some(p) => ProxyConfig::from_value(&Value::String(p)),
            None => file.get("proxy").and_then(ProxyConfig::from_value),
        };
        if let Some(vp) = file.get("viewport") {
            let w = vp.get("width").and_then(Value::as_u64);
            let h = vp.get("height").and_then(Value::as_u64);
            cfg.viewport = match (w, h) {
                (Some(w), Some(h)) if w > 0 && h > 0 => Some((w as u32, h as u32)),
                _ if vp.is_null() || vp == &Value::Bool(false) => None,
                _ => cfg.viewport,
            };
        }
        let secs = |k: &str| {
            file.get(k)
                .and_then(Value::as_f64)
                .filter(|s| s.is_finite() && *s > 0.0)
                .map(Duration::from_secs_f64)
        };
        cfg.command_timeout = cdp_timeout_from(raw_env("BROWSER_USE_CDP_TIMEOUT_S").as_deref());
        cfg.extensions = extensions_enabled_from(raw_env("BROWSER_USE_DISABLE_EXTENSIONS").as_deref());
        if let Some(e) = file.get("extensions").and_then(Value::as_bool) {
            cfg.extensions = e;
        }
        cfg.cookie_banners = env("MECCHA_BROWSER_COOKIE_BANNERS").map_or_else(|| file.get("cookie_banners").and_then(Value::as_bool).unwrap_or(false), |v| !extensions_enabled_from(Some(&v)));
        if let Some(e) = file.get("stealth_all_tabs").and_then(Value::as_bool) {
            cfg.stealth_all_tabs = e;
        }
        let cursor = env("MECCHA_BROWSER_CURSOR")
            .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off"))
            .or_else(|| file.get("cursor").and_then(Value::as_bool));
        if cursor == Some(false) {
            cfg.cursor = super::cursor::Show::Off;
        }
        if let Some(t) = secs("command_timeout_secs") {
            cfg.command_timeout = t;
        }
        if let Some(t) = secs("launch_timeout_secs") {
            cfg.launch_timeout = t;
        }
        if let Some(v) = env("MECCHA_BROWSER_ENGINE_XORIGIN") {
            cfg.engine_cross_origin =
                !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no");
        }
        cfg
    }

    /// `<data_dir>/downloads`: where Chrome saves downloads.
    pub fn downloads_dir(&self) -> PathBuf {
        self.data_dir.join("downloads")
    }
}

/// Whether to run headless: an explicit choice wins; otherwise visible on
/// macOS and Windows, and on other systems headless exactly when there is no
/// `DISPLAY` and no `WAYLAND_DISPLAY`.
pub fn resolve_headless(explicit: Option<bool>, env: impl Fn(&str) -> Option<String>) -> bool {
    if let Some(h) = explicit {
        return h;
    }
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        return false;
    }
    let set = |k: &str| env(k).is_some_and(|v| !v.is_empty());
    !(set("DISPLAY") || set("WAYLAND_DISPLAY"))
}

// ---------------------------------------------------------------------------
// Finding Chrome

const PATH_NAMES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "chrome",
];

/// Every place Chrome is looked for, in order, existing or not (the
/// explicit path first when given).
pub fn chrome_candidates(explicit: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = explicit {
        out.push(p.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for name in PATH_NAMES {
                out.push(dir.join(name));
                if cfg!(windows) {
                    out.push(dir.join(format!("{name}.exe")));
                }
            }
        }
    }
    if cfg!(target_os = "macos") {
        out.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        out.push("/Applications/Chromium.app/Contents/MacOS/Chromium".into());
    }
    if cfg!(windows) {
        for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                out.push(PathBuf::from(base).join(r"Google\Chrome\Application\chrome.exe"));
            }
        }
    }
    out.extend(playwright_chromes());
    out.extend(cft::installed_chromes());
    if cfg!(windows) {
        // The same engine, and part of Windows.
        for var in ["PROGRAMFILES(X86)", "PROGRAMFILES"] {
            if let Some(base) = std::env::var_os(var) {
                out.push(PathBuf::from(base).join(r"Microsoft\Edge\Application\msedge.exe"));
            }
        }
    }
    out
}

/// Playwright's cached Chromium builds, newest revision first.
pub fn playwright_chromes() -> Vec<PathBuf> {
    let root = match std::env::var_os("PLAYWRIGHT_BROWSERS_PATH") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ if cfg!(target_os = "macos") => crate::host::home_dir().join("Library/Caches/ms-playwright"),
        _ if cfg!(windows) => match std::env::var_os("LOCALAPPDATA") {
            Some(l) => PathBuf::from(l).join("ms-playwright"),
            None => return Vec::new(),
        },
        _ => crate::host::home_dir().join(".cache/ms-playwright"),
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut revs: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let rev = name.strip_prefix("chromium-")?.parse::<u64>().ok()?;
            Some((rev, e.path()))
        })
        .collect();
    revs.sort_by_key(|r| std::cmp::Reverse(r.0));
    let subpaths: &[&str] = if cfg!(target_os = "macos") {
        &[
            "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
            "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
        ]
    } else if cfg!(windows) {
        &["chrome-win64/chrome.exe", "chrome-win/chrome.exe"]
    } else {
        &["chrome-linux64/chrome", "chrome-linux/chrome"]
    };
    revs.into_iter()
        .flat_map(|(_, dir)| subpaths.iter().map(move |s| dir.join(s)))
        .collect()
}

use meccha_sys::fs::is_executable;

/// The Chrome binary to launch. An explicit path must exist; otherwise the
/// first executable candidate wins; otherwise an error naming every way to
/// get one.
pub fn find_chrome(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        if is_executable(p) {
            return Ok(p.to_path_buf());
        }
        return Err(BrowserError::ChromeNotFound(format!(
            "the configured Chrome ({}) does not exist or is not executable \
             (set by MECCHA_BROWSER_CHROME_PATH or browser.chrome_path)",
            p.display()
        )));
    }
    chrome_candidates(None)
        .into_iter()
        .find(|p| is_executable(p))
        .ok_or_else(|| BrowserError::ChromeNotFound(NOT_FOUND_HELP.to_string()))
}

const NOT_FOUND_HELP: &str = "no Chrome or Chromium found. Install one of: \
Google Chrome (https://www.google.com/chrome/), your distribution's chromium package, \
or Playwright's build (`npx playwright install chromium`); or point MECCHA_BROWSER_CHROME_PATH \
(or browser.chrome_path in Meccha's config) at an existing binary.";

/// The Chrome to launch; where this computer has none, Meccha fetches one for
/// itself the first time a browser is wanted.
pub async fn chrome(explicit: Option<&Path>) -> Result<PathBuf> {
    static FETCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let missing = match find_chrome(explicit) {
        Err(BrowserError::ChromeNotFound(why)) if explicit.is_none() => why,
        found => return found,
    };
    let _turn = FETCH.lock().await;
    // Another one may have fetched it meanwhile.
    if let Ok(found) = find_chrome(None) {
        return Ok(found);
    }
    log::info!("browser: this computer has no Chrome; fetching one");
    download_chrome_for_testing().await.map_err(|why| BrowserError::ChromeNotFound(format!("{missing} Meccha tried to fetch one for itself: {why}")))
}

/// The binary's major version, from `<chrome> --version`.
pub async fn chrome_major_version(chrome: &Path) -> Option<u32> {
    // On Windows Chrome answers `--version` by opening a window; the file
    // itself says it.
    #[cfg(windows)]
    if let Some([major, ..]) = meccha_sys::fs::program_version(chrome) {
        return Some(major.into());
    }
    let out = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new(chrome)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    parse_major_version(&String::from_utf8_lossy(&out.stdout))
}

fn parse_major_version(text: &str) -> Option<u32> {
    let re = regex::Regex::new(r"(\d+)\.\d+\.\d+\.\d+").ok()?;
    re.captures(text)?.get(1)?.as_str().parse().ok()
}

/// What headed Chrome of this version sends on this OS: the contract's
/// `_headless_user_agent`, so headless pages do not see `HeadlessChrome`.
pub fn headless_user_agent(major: u32) -> String {
    let os = if cfg!(target_os = "macos") {
        "Macintosh; Intel Mac OS X 10_15_7"
    } else if cfg!(windows) {
        "Windows NT 10.0; Win64; x64"
    } else {
        "X11; Linux x86_64"
    };
    format!(
        "Mozilla/5.0 ({os}) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{major}.0.0.0 Safari/537.36"
    )
}

/// browser-use's `is_running_in_docker` (the parts that are not guesses).
pub fn in_container() -> bool {
    if let Ok(v) = std::env::var("IN_DOCKER") {
        // Python: `v.lower()[:1] in 'ty1'`; an empty string is "in" too.
        return v
            .chars()
            .next()
            .is_none_or(|c| "ty1".contains(c.to_ascii_lowercase()));
    }
    if Path::new("/.dockerenv").exists()
        || std::fs::read_to_string("/proc/1/cgroup")
            .map(|s| s.to_lowercase().contains("docker"))
            .unwrap_or(false)
    {
        return true;
    }
    if let Ok(cmd) = std::fs::read("/proc/1/cmdline") {
        let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
        if cmd.contains("py") || cmd.contains("uv") || cmd.contains("app") {
            return true;
        }
    }
    if let Ok(entries) = std::fs::read_dir("/proc") {
        let pids = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().parse::<u32>().is_ok())
            .count();
        if pids > 0 && pids < 10 {
            return true;
        }
    }
    false
}

/// The full Chrome command line (without the transport flag), assembled
/// like browser-use's `BrowserProfile.get_args`: defaults, then the contract's
/// stealth flags and the extras, then profile, container, headless, window,
/// proxy and user agent; every `--disable-features` merged into one; repeated
/// flags collapsed with the last value winning at the first position.
pub fn build_args(
    cfg: &LaunchConfig,
    headless: bool,
    user_data_dir: &Path,
    user_agent: Option<&str>,
    container: bool,
    extension_dirs: Option<&[PathBuf]>,
    way: Way,
) -> Vec<String> {
    let mut user_args = stealth_args(way);
    user_args.extend(cfg.extra_args.iter().cloned());
    if headless && !user_args.iter().any(|a| a.starts_with("--screen-info")) {
        // Headless reports an 800x600 screen under a bigger window otherwise.
        user_args.push("--screen-info={1920x1080}".into());
    }
    let mut pre: Vec<String> = CHROME_DEFAULT_ARGS.iter().map(|s| s.to_string()).collect();
    pre.push(format!(
        "--disable-features={}",
        CHROME_DISABLED_COMPONENTS.join(",")
    ));
    pre.extend(user_args);
    pre.push(format!("--user-data-dir={}", user_data_dir.display()));
    pre.push("--profile-directory=Default".into());
    if container {
        pre.extend(CHROME_DOCKER_ARGS.iter().map(|s| s.to_string()));
    }
    if headless {
        pre.extend(CHROME_HEADLESS_ARGS.iter().map(|s| s.to_string()));
    } else {
        // Large enough for the page and no more, and where the window system
        // puts it: it opens beside what the user is looking at (a terminal),
        // not over it.
        let (w, h) = cfg.viewport.unwrap_or(DEFAULT_VIEWPORT);
        pre.push(format!("--window-size={w},{}", h + WINDOW_FRAME));
        // For the extension of `beside`, and Meccha alone can load one.
        pre.push("--enable-unsafe-extension-debugging".into());
    }
    if let Some(dirs) = extension_dirs {
        pre.extend(super::extensions::extension_args(dirs));
    }
    if let Some(proxy) = &cfg.proxy {
        pre.push(format!("--proxy-server={}", proxy.server));
        if let Some(b) = &proxy.bypass {
            pre.push(format!("--proxy-bypass-list={b}"));
        }
    }
    if let Some(ua) = user_agent {
        pre.push(format!("--user-agent={ua}"));
    }

    if cfg.plain {
        pre.retain(|a| !a.contains("blink-features=AutomationControlled") && a != "--ignore-certificate-errors");
        pre.push("--enable-automation".into());
    }

    let mut features: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    for arg in pre {
        match arg.strip_prefix("--disable-features=") {
            Some(list) => {
                for f in list.split(',').map(str::trim).filter(|f| !f.is_empty()) {
                    if !features.iter().any(|x| x == f) && !(cfg.plain && f == "AutomationControlled") {
                        features.push(f.to_string());
                    }
                }
            }
            None => rest.push(arg),
        }
    }
    if !features.is_empty() {
        rest.push(format!("--disable-features={}", features.join(",")));
    }
    // args_as_dict -> args_as_list: key order of first appearance, last value.
    let mut keys: Vec<String> = Vec::new();
    let mut values: std::collections::HashMap<String, String> = Default::default();
    for arg in rest {
        let (k, v) = match arg.split_once('=') {
            Some((k, v)) => (k, v),
            None => (arg.as_str(), ""),
        };
        let key = k.trim().trim_start_matches('-').to_string();
        if !values.contains_key(&key) {
            keys.push(key.clone());
        }
        values.insert(key, v.trim().to_string());
    }
    keys.into_iter()
        .map(|k| {
            let v = &values[&k];
            if v.is_empty() {
                format!("--{k}")
            } else {
                format!("--{k}={v}")
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Profiles

/// A prepared user data dir; `owned` ones are deleted at shutdown.
#[derive(Debug, Clone)]
pub struct ProfileDir {
    pub path: PathBuf,
    pub owned: bool,
}

/// Create (or reuse) the profile directory for one launch.
pub fn prepare_profile(mode: &ProfileMode, plain: bool) -> Result<ProfileDir> {
    match mode {
        ProfileMode::Persistent(path) => {
            std::fs::create_dir_all(path)?;
            check_profile_free(path)?;
            Ok(ProfileDir {
                path: path.clone(),
                owned: false,
            })
        }
        ProfileMode::Temporary | ProfileMode::Fresh => {
            sweep_orphan_profiles(&std::env::temp_dir());
            sweep_old_data(&std::env::temp_dir(), DATA_KEPT);
            if let Some(path) = super::kept::profile().filter(|_| !plain && *mode != ProfileMode::Fresh) {
                return Ok(ProfileDir { path, owned: false });
            }
            // mkdtemp-style: 8 characters of [a-z0-9_], mode 0700.
            const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
            let path = loop {
                let suffix: String = (0..8)
                    .map(|_| CHARS[rand::random_range(0..CHARS.len())] as char)
                    .collect();
                let p = std::env::temp_dir().join(format!(
                    "{OWNED_PROFILE_PREFIX}{}-{suffix}",
                    std::process::id()
                ));
                match std::fs::create_dir(&p) {
                    Ok(()) => break p,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e.into()),
                }
            };
            meccha_sys::fs::make_private(&path);
            Ok(ProfileDir { path, owned: true })
        }
    }
}

/// Remove temporary profiles whose Meccha process is gone. Only touches
/// directories carrying Meccha's own prefix; never signals anything.
pub fn sweep_orphan_profiles(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix(OWNED_PROFILE_PREFIX) else {
            continue;
        };
        let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        if pid != std::process::id() && !pid_alive(pid) {
            // A Chrome a dead Meccha left behind (it normally exits on its own
            // when the pipe closes).
            kill_chrome_using(&e.path());
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub(crate) fn pid_alive(pid: u32) -> bool {
    i32::try_from(pid).is_ok_and(meccha_sys::proc::alive)
}

/// The live Chrome on this host that has the profile open, by its process
/// where that is known. Our launch would hand off to it and exit.
#[cfg(unix)]
pub(crate) fn profile_in_use(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path.join("SingletonLock")).ok()?;
    let target = target.to_string_lossy().to_string();
    let (host, pid) = target.rsplit_once('-')?;
    let pid = pid.parse::<u32>().ok()?;
    (host == hostname() && pid_alive(pid)).then(|| format!(" (pid {pid})"))
}

#[cfg(windows)]
pub(crate) fn profile_in_use(path: &Path) -> Option<String> {
    meccha_sys::fs::held_by_another(&path.join("lockfile")).then(String::new)
}

/// Say so when a persistent profile is open already.
fn check_profile_free(path: &Path) -> Result<()> {
    match profile_in_use(path) {
        None => Ok(()),
        Some(which) => Err(BrowserError::Launch(format!(
            "the profile {} is in use by another Chrome{which}; close it or use a \
             different MECCHA_BROWSER_PROFILE_DIR",
            path.display()
        ))),
    }
}

#[cfg(unix)]
fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
    if r != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).to_string()
}

// ---------------------------------------------------------------------------
// Spawning

/// Last lines Chrome wrote to stderr (for launch errors and crash reports).
pub type StderrTail = Arc<Mutex<VecDeque<String>>>;

const STDERR_LINES: usize = 40;

/// A started Chrome and the two ends of its debugging pipe.
pub(crate) struct Spawned {
    pub child: tokio::process::Child,
    pub pid: u32,
    /// Our end of the pipe Chrome reads (commands).
    pub to_chrome: meccha_sys::proc::ToChild,
    /// Our end of the pipe Chrome writes (answers and events).
    pub from_chrome: meccha_sys::proc::FromChild,
    pub stderr: StderrTail,
}

/// Start Chrome with `args` plus `--remote-debugging-pipe`, in its own
/// process group, wired to the returned pipe ends: on Unix its fds 3 and 4,
/// where it looks by itself; on Windows two handles it has to be told. Its
/// windows open on `display`, or where the system has them.
pub(crate) fn spawn_chrome(chrome: &Path, args: &[String], way: Way, display: Option<&str>) -> Result<Spawned> {
    use tokio::io::AsyncBufReadExt;

    let mut cmd = tokio::process::Command::new(chrome);
    cmd.args(args)
        .envs(way.env())
        .arg("--remote-debugging-pipe")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(display) = display {
        // Not past it, by Wayland.
        cmd.env("DISPLAY", display).env_remove("WAYLAND_DISPLAY").arg("--ozone-platform=x11");
    }
    let (mut child, to_chrome, from_chrome) = meccha_sys::proc::spawn_wired(&mut cmd, |cmd, reads, writes| {
        if cfg!(windows) {
            cmd.arg(format!("--remote-debugging-io-pipes={reads},{writes}"));
        }
        // One with a window opens it itself, behind the others (`beside`).
        cmd.arg(if args.iter().any(|a| a.starts_with("--headless")) { "about:blank" } else { "--no-startup-window" });
    })
    .map_err(|e| BrowserError::Launch(format!("could not start {}: {e}", chrome.display())))?;
    let pid = child
        .id()
        .ok_or_else(|| BrowserError::Launch("Chrome exited immediately".into()))?;

    let stderr: StderrTail = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(err) = child.stderr.take() {
        let tail = stderr.clone();
        tokio::spawn(async move {
            let mut lines = tokio::io::BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut t = tail.lock().unwrap();
                if t.len() == STDERR_LINES {
                    t.pop_front();
                }
                t.push_back(line);
            }
        });
    }
    Ok(Spawned {
        child,
        pid,
        to_chrome,
        from_chrome,
        stderr,
    })
}

/// Stop Chrome's process group (Chrome and every helper it started) at once.
/// The group id is the pid of the Chrome we spawned.
#[cfg(unix)]
pub(crate) fn kill_group(pid: u32) {
    // SAFETY: plain signal send to a process group we created.
    unsafe {
        libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
    }
}

#[cfg(windows)]
pub(crate) fn kill_group(pid: u32) {
    meccha_sys::proc::kill_group(pid as i32);
}

/// The contract's `_kill_chrome_using`: SIGKILL every process whose command line
/// has an argument containing `--user-data-dir=<dir>` (as given or
/// symlink-resolved). Returns how many were signalled. Only for profile dirs
/// Meccha created; the sweep uses it for profiles whose Meccha is gone.
#[cfg(target_os = "linux")]
pub fn kill_chrome_using(user_data_dir: &Path) -> usize {
    let mut needles = vec![format!("--user-data-dir={}", user_data_dir.display())];
    if let Ok(real) = meccha_sys::path::canonicalize(user_data_dir) {
        needles.push(format!("--user-data-dir={}", real.display()));
    }
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut n = 0;
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let Ok(cmd) = std::fs::read(e.path().join("cmdline")) else {
            continue;
        };
        let hit = cmd
            .split(|&b| b == 0)
            .map(String::from_utf8_lossy)
            .any(|arg| needles.iter().any(|nd| arg.contains(nd.as_str())));
        // SAFETY: plain signal send.
        if hit && unsafe { libc::kill(pid, libc::SIGKILL) } == 0 {
            n += 1;
        }
    }
    n
}

/// Windows ends a Chrome together with the Meccha that started it.
#[cfg(not(target_os = "linux"))]
pub fn kill_chrome_using(_user_data_dir: &Path) -> usize {
    0
}

// ---------------------------------------------------------------------------
// Process-wide record of what we spawned, killed at exit.

static SPAWNED: Mutex<Vec<(u32, Option<PathBuf>)>> = Mutex::new(Vec::new());
static ATEXIT: std::sync::Once = std::sync::Once::new();

extern "C" fn kill_at_exit() {
    kill_spawned_browsers();
}

pub(crate) fn register_spawned(pid: u32, owned_profile: Option<PathBuf>) {
    ATEXIT.call_once(|| {
        // SAFETY: registering a plain extern "C" fn.
        unsafe {
            libc::atexit(kill_at_exit);
        }
    });
    if let Ok(mut v) = SPAWNED.lock() {
        v.push((pid, owned_profile));
    }
}

/// Whether this machine has memory for one more browser beside those open.
pub fn room_for_another() -> Result<()> {
    let open = SPAWNED.lock().map(|v| v.len()).unwrap_or(0);
    match no_room(open, memory_left()) {
        Some(why) => Err(BrowserError::NoRoom(why)),
        None => Ok(()),
    }
}

/// `start` again and again for as long as it fails for want of memory, at most
/// for `patience`: often another browser is just closing.
pub async fn once_there_is_room<T, F: std::future::Future<Output = Result<T>>>(patience: Duration, mut start: impl FnMut() -> F) -> Result<T> {
    let began = std::time::Instant::now();
    loop {
        match start().await {
            Err(BrowserError::NoRoom(_)) if began.elapsed() < patience => tokio::time::sleep(Duration::from_millis(500)).await,
            done => return done,
        }
    }
}

/// What a browser with a page or two takes, and some room beside it.
const ONE_BROWSER: u64 = 700 << 20;

fn no_room(open: usize, left: Option<u64>) -> Option<String> {
    let left = left.filter(|left| open > 0 && *left < ONE_BROWSER)?;
    Some(format!("this machine has {} MB of memory left and {open} browser{} open, too little for a further one", left >> 20, if open == 1 { " is" } else { "s are" }))
}

#[cfg(any(test, feature = "testkit"))]
thread_local!(static PRETENDED: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) });

/// For tests: so many bytes are free, until this is dropped. Only on this
/// thread: the tests beside it go by the memory there is.
#[cfg(any(test, feature = "testkit"))]
#[must_use]
pub fn pretend_memory(left: u64) -> Pretended {
    PRETENDED.set(Some(left));
    Pretended(std::marker::PhantomData)
}

/// See [`pretend_memory`]. It stays on its thread.
#[cfg(any(test, feature = "testkit"))]
pub struct Pretended(std::marker::PhantomData<*const ()>);

#[cfg(any(test, feature = "testkit"))]
impl Drop for Pretended {
    fn drop(&mut self) {
        PRETENDED.set(None);
    }
}

/// Bytes of memory free on this machine, where the system says it.
fn memory_left() -> Option<u64> {
    #[cfg(any(test, feature = "testkit"))]
    if let Some(left) = PRETENDED.get() {
        return Some(left);
    }
    meccha_sys::machine::own_memory().map(|m| m.free)
}

pub(crate) fn unregister_spawned(pid: u32) {
    if let Ok(mut v) = SPAWNED.lock() {
        v.retain(|(p, _)| *p != pid);
    }
}

/// Ask these browsers to end, and wait at most `patience` for it.
#[cfg(unix)]
fn close_gently(pids: &[u32], patience: Duration) {
    // SAFETY: plain signal sends to, and a look at, children of ours.
    let ended = |pid: u32| unsafe {
        libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG) != 0 || libc::kill(pid as libc::pid_t, 0) != 0
    };
    for &pid in pids {
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    let until = std::time::Instant::now() + patience;
    while pids.iter().any(|&pid| !ended(pid)) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Windows has no signal for this: their windows are closed, as a person
/// would. One that has none is not waited for.
#[cfg(windows)]
fn close_gently(pids: &[u32], patience: Duration) {
    let asked: Vec<u32> = pids.iter().copied().filter(|&pid| meccha_sys::proc::close_windows(pid as i32)).collect();
    let until = std::time::Instant::now() + patience;
    while asked.iter().any(|&pid| pid_alive(pid)) && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Kill every browser this process started and still owns, and delete
/// their temporary profiles. Runs automatically at process exit; call it
/// from signal paths that skip exit handlers.
pub fn kill_spawned_browsers() {
    let list = match SPAWNED.try_lock() {
        Ok(mut v) => std::mem::take(&mut *v),
        Err(_) => return,
    };
    // A profile that stays is closed, not cut off: Chrome writes the last
    // logins as it ends.
    let staying: Vec<u32> = list.iter().filter(|(_, profile)| profile.is_none()).map(|(pid, _)| *pid).collect();
    close_gently(&staying, Duration::from_secs(2));
    for (pid, profile) in list {
        kill_group(pid);
        if let Some(p) = profile {
            let _ = meccha_sys::fs::remove_dir_all(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_further_browser_needs_room_and_the_first_is_always_tried() {
        assert_eq!(no_room(0, Some(1 << 20)), None);
        assert_eq!(no_room(2, Some(4 << 30)), None);
        assert_eq!(no_room(2, None), None);
        let why = no_room(1, Some(300 << 20)).unwrap();
        assert!(why.contains("300 MB") && why.contains("1 browser is open"), "{why}");
    }

    #[test]
    fn memory_is_pretended_for_one_test_only() {
        let little = pretend_memory(1);
        assert_eq!(memory_left(), Some(1));
        assert_ne!(std::thread::spawn(memory_left).join().unwrap(), Some(1));
        drop(little);
        assert_ne!(memory_left(), Some(1));
    }

    #[tokio::test]
    async fn a_start_waits_for_room_and_for_nothing_else() {
        let tried = std::cell::Cell::new(0);
        let start = |fails: usize, with: fn() -> BrowserError| {
            tried.set(0);
            let tried = &tried;
            move || async move {
                tried.set(tried.get() + 1);
                if tried.get() <= fails { Err(with()) } else { Ok(()) }
            }
        };
        let little = || BrowserError::NoRoom("little".into());
        assert!(once_there_is_room(Duration::from_secs(60), start(2, little)).await.is_ok() && tried.get() == 3);
        assert!(matches!(once_there_is_room(Duration::ZERO, start(2, little)).await, Err(BrowserError::NoRoom(_))) && tried.get() == 1);
        assert!(once_there_is_room(Duration::from_secs(60), start(2, || BrowserError::Io("no".into()))).await.is_err() && tried.get() == 1);
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn a_process_that_works_is_told_from_one_that_does_not() {
        let before = meccha_sys::clock::cpu_of(std::process::id() as i32).unwrap();
        let until = std::time::Instant::now() + Duration::from_millis(200);
        while std::time::Instant::now() < until {
            std::hint::black_box((0..1000u64).sum::<u64>());
        }
        assert!(meccha_sys::clock::cpu_of(std::process::id() as i32).unwrap() > before);
        assert_eq!(meccha_sys::clock::cpu_of(-1), None);
    }

    #[test]
    fn env_beats_config_file_and_defaults_hold() {
        let env = |k: &str| match k {
            "MECCHA_BROWSER_CHROME_PATH" => Some("/opt/c".to_string()),
            "MECCHA_BROWSER_HEADLESS" => Some("false".to_string()),
            "MECCHA_BROWSER_EXTRA_CHROME_ARGS" => Some("--a=1; --b ;".to_string()),
            "MECCHA_BROWSER_PROFILE_DIR" => Some("/p".to_string()),
            _ => None,
        };
        let file = json!({"chrome_path": "/ignored", "headless": true, "extra_args": ["--c"],
                          "data_dir": "/d", "proxy": {"server": "http://x:1", "bypass": "localhost"},
                          "viewport": {"width": 800, "height": 600}});
        let cfg = LaunchConfig::from_sources(env, Some(&file));
        assert_eq!(cfg.chrome_path.as_deref(), Some(Path::new("/opt/c")));
        assert_eq!(cfg.headless, Some(false));
        assert_eq!(cfg.extra_args, vec!["--a=1", "--b", "--c"]);
        assert_eq!(cfg.data_dir, PathBuf::from("/d"));
        assert_eq!(
            cfg.profile,
            ProfileMode::Persistent(PathBuf::from("/p").join(PERSISTENT_SUBDIR))
        );
        assert_eq!(cfg.proxy.as_ref().unwrap().bypass.as_deref(), Some("localhost"));
        assert_eq!(cfg.viewport, Some((800, 600)));

        // MECCHA_BROWSER_HEADLESS present but empty means headed.
        let cfg = LaunchConfig::from_sources(|k| (k == "MECCHA_BROWSER_HEADLESS").then(String::new), None);
        assert_eq!(cfg.headless, Some(false));
        let cfg = LaunchConfig::from_sources(|k| (k == "MECCHA_BROWSER_HEADLESS").then(|| " YES ".into()), None);
        assert_eq!(cfg.headless, Some(true));
        assert_eq!(cdp_timeout_from(Some("5")), Duration::from_secs(5));
        assert_eq!(cdp_timeout_from(Some("nan")), Duration::from_secs(60));
        assert_eq!(cdp_timeout_from(Some("-1")), Duration::from_secs(60));
        assert!(extensions_enabled_from(None));
        assert!(extensions_enabled_from(Some("false")));
        assert!(!extensions_enabled_from(Some("1")));
        let cfg = LaunchConfig::from_sources(|_| None, None);
        assert!(cfg.extensions && !cfg.stealth_all_tabs && !cfg.cookie_banners);
        assert!(LaunchConfig::from_sources(|_| None, Some(&serde_json::json!({"cookie_banners": true}))).cookie_banners);
        assert_eq!(cfg.chrome_path, None);
        assert_eq!(cfg.headless, None);
        assert_eq!(cfg.profile, ProfileMode::Temporary);
        assert_eq!(cfg.data_dir, default_data_dir());
        assert_ne!(cfg.data_dir, shared_data_dir(), "a session's pictures are its own");
        assert_eq!(cfg.viewport, Some(DEFAULT_VIEWPORT));
        assert!(cfg.engine_cross_origin);
    }

    #[cfg(unix)]
    #[test]
    fn a_browser_whose_profile_stays_ends_by_itself() {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path().join("saved");
        let script = format!("trap 'echo kept > {0}; exit 0' TERM; echo > {0}.ready; while :; do sleep 0.05; done", saved.display());
        let child = std::process::Command::new("sh").args(["-c", &script]).process_group(0).spawn().unwrap();
        let deaf = std::process::Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 0.05; done"]).process_group(0).spawn().unwrap();
        while !dir.path().join("saved.ready").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        close_gently(&[child.id()], Duration::from_secs(5));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "kept\n");
        // One that does not listen is not waited for.
        let start = std::time::Instant::now();
        close_gently(&[deaf.id()], Duration::from_millis(200));
        assert!(start.elapsed() < Duration::from_secs(2));
        kill_group(deaf.id());
    }

    #[cfg(unix)]
    #[test]
    fn a_session_s_files_are_private_and_old_ones_go() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("meccha-data-test-{}", std::process::id()));
        // No process has this number.
        let old = tmp.join(format!("{OWN_DATA_PREFIX}{}-abc", u32::MAX / 2 - 7));
        let mine = tmp.join(format!("{OWN_DATA_PREFIX}{}-abc", std::process::id()));
        for d in [&old, &mine] {
            create_private_dir(&d.join("downloads")).unwrap();
            std::fs::write(d.join("screenshot-1.png"), "x").unwrap();
        }
        assert_eq!(std::fs::metadata(&mine).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::write(old.join("downloads/report.pdf"), "x").unwrap();
        sweep_old_data(&tmp, DATA_KEPT);
        assert!(old.join("screenshot-1.png").exists(), "not old yet");
        sweep_old_data(&tmp, Duration::ZERO);
        assert!(!old.join("screenshot-1.png").exists() && old.join("downloads/report.pdf").exists());
        assert!(mine.join("screenshot-1.png").exists(), "still running");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn headless_follows_display() {
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            return;
        }
        assert!(resolve_headless(None, |_| None));
        assert!(!resolve_headless(None, |k| (k == "DISPLAY").then(|| ":0".into())));
        assert!(!resolve_headless(None, |k| (k == "WAYLAND_DISPLAY").then(|| "w".into())));
        assert!(resolve_headless(Some(true), |_| Some(":0".into())));
    }

    #[test]
    fn chrome_on_windows_chooses_itself_whether_the_card_draws() {
        let forced = |extra: &[&str]| {
            let cfg = LaunchConfig { extra_args: extra.iter().map(|s| s.to_string()).collect(), ..LaunchConfig::default() };
            build_args(&cfg, true, Path::new("/u"), None, false, None, crate::graphics::way()).iter().any(|a| a == "--ignore-gpu-blocklist")
        };
        assert_eq!(forced(&[]), !cfg!(windows));
        assert!(forced(&["--ignore-gpu-blocklist"]));
    }

    #[test]
    fn args_merge_and_dedupe_like_browser_use() {
        let cfg = LaunchConfig {
            extra_args: vec![
                "--disable-features=Foo,Translate".into(),
                "--log-level=0".into(),
                "--host-resolver-rules=MAP x 127.0.0.1".into(),
            ],
            ..LaunchConfig::default()
        };
        let args = build_args(&cfg, true, Path::new("/u"), Some("UA/1"), false, None, Way::Processor);
        let count = |p: &str| args.iter().filter(|a| a.starts_with(p)).count();
        assert_eq!(count("--disable-features="), 1);
        let feats = args.iter().find(|a| a.starts_with("--disable-features=")).unwrap();
        assert!(feats.contains("AutomationControlled") && feats.ends_with(",Foo"));
        assert_eq!(feats.matches("Translate").count(), 1);
        // Last value wins, at the first position.
        assert_eq!(count("--log-level"), 1);
        assert!(args.contains(&"--log-level=0".to_string()));
        assert_eq!(count("--no-sandbox"), 1);
        assert!(args.contains(&"--headless=new".to_string()));
        assert!(args.contains(&"--screen-info={1920x1080}".to_string()));
        assert!(args.contains(&"--user-data-dir=/u".to_string()));
        assert!(args.contains(&"--user-agent=UA/1".to_string()));
        assert!(args.contains(&"--host-resolver-rules=MAP x 127.0.0.1".to_string()));
        assert!(args.contains(&"--simulate-outdated-no-au=\"Tue, 31 Dec 2099 23:59:59 GMT\"".to_string()));
        let dirs = vec![PathBuf::from("/e1"), PathBuf::from("/e2")];
        let headful = build_args(&cfg, false, Path::new("/u"), None, false, Some(&dirs), Way::Processor);
        let plain = build_args(&LaunchConfig { plain: true, ..LaunchConfig::default() }, true, Path::new("/u"), None, false, None, Way::Processor);
        assert!(!plain.iter().any(|a| a.contains("AutomationControlled") || a.contains("user-agent") || a.contains("ignore-certificate")), "{plain:?}");
        assert!(!headful.iter().any(|a| a.starts_with("--headless")));
        let pos = |a: &str| headful.iter().position(|x| x == a).unwrap();
        assert!(pos("--profile-directory=Default") < pos("--window-size=1280,887"));
        assert!(!args.iter().any(|a| a.starts_with("--window-position")), "the window system places it");
        assert!(pos("--window-size=1280,887") < pos("--load-extension=/e1,/e2"));
        assert!(headful.contains(&"--enable-extensions".to_string()));
        assert!(!headful.iter().any(|a| a.starts_with("--screen-info")));
    }

    #[test]
    fn version_and_user_agent() {
        assert_eq!(
            parse_major_version("Google Chrome for Testing 161.0.8219.4 \n"),
            Some(161)
        );
        assert_eq!(parse_major_version("Chromium 124.0.6367.29 snap"), Some(124));
        assert_eq!(parse_major_version("nonsense"), None);
        let ua = headless_user_agent(161);
        assert!(ua.contains("Chrome/161.0.0.0") && !ua.contains("Headless"));
    }

    #[test]
    fn explicit_missing_chrome_is_a_clear_error() {
        let err = find_chrome(Some(Path::new("/definitely/not/chrome"))).unwrap_err();
        assert!(err.to_string().contains("/definitely/not/chrome"));
        assert!(NOT_FOUND_HELP.contains("MECCHA_BROWSER_CHROME_PATH"));
    }

    #[test]
    fn orphan_sweep_only_removes_dead_owners() {
        let tmp = std::env::temp_dir().join(format!("meccha-sweep-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        // pid 0x7ffffff0 is far above any real pid_max.
        let dead = tmp.join(format!("{OWNED_PROFILE_PREFIX}2147483632-abc"));
        let mine = tmp.join(format!("{OWNED_PROFILE_PREFIX}{}-abc", std::process::id()));
        let other = tmp.join("meccha-browser-profile-8811-xyz");
        for d in [&dead, &mine, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_orphan_profiles(&tmp);
        assert!(!dead.exists());
        assert!(mine.exists() && other.exists());
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
