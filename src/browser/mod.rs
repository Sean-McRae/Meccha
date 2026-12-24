//! The native browser: Pyris Browse rebuilt in Rust, driven over the Chrome
//! DevTools Protocol with no Python, sidecar or websocket. Design:
//! `docs/superpowers/specs/2026-12-23-native-browser-design.md`; porting
//! spec (every endpoint, action and constant): `pyris-inventory.md` §8.
//!
//! # Layers
//!
//! ```text
//! src/tools/browser.rs  the Meccha `Browser` tool (WP7)
//!   │
//! control (WP7) ── /start /act /stop, owner lock, bounded_read, memory/history
//!   │  dispatch::Router: Request -> Response, Pyris route table
//!   │
//! dom (WP1) · actions (WP2) · input (WP3) · capture (WP4) · stream (WP5)
//! net, pages (WP6)        coupled only through traits.rs:
//!                         IndexSource, FrameSource, ActDispatch, Action
//!   │
//! daemon_state ── Pyris `S`, the four locks, per-package state (`ext`)
//! pyfmt ───────── Python repr/round/json.dumps semantics for wire text
//! session ─────── Browser (lazy, one per process) -> BrowserInstance (one
//!   │             Chrome) -> Page (one tab, one flattened CDP session);
//!   │             target manager task: registry, per-target setup, hooks,
//!   │             BrowserEvent bus, agent focus
//! launch ──────── find Chrome, browser-use + Pyris flags, profile, data dir,
//!   │             extensions (extensions.rs), Chrome for Testing (cft.rs),
//!   │             spawn on --remote-debugging-pipe
//! cdp ─────────── CdpClient: send/timeout, sessions, filtered event streams
//! ```
//!
//! # For the engineers building on this
//!
//! - Get a page: `let page = Browser::global().first_page().await?;` (the
//!   agent-focused tab; or `new_page`). `page.send(method, params)`
//!   addresses its session; `page.cdp().send(.., Some(session))` any other
//!   session; `page.instance()` reaches the browser (targets, OOPIF
//!   sessions, focus, events, data dir, pid).
//! - Events: `page.subscribe(EventFilter::method("Network.*"))` (scoped to
//!   the page) or `cdp.subscribe(EventFilter::method(..).session(id))`.
//!   Subscribe before triggering. Handle events on your own task; it is fine
//!   to `send(..).await` from there. To answer an event without waiting
//!   (screencast acks, `Fetch.continueRequest`), use
//!   `CdpClient::send_detached`. The reader never runs your code, so the
//!   deadlock Pyris hit is impossible, but an unread stream does grow:
//!   drop streams you no longer need. Lifecycle signals (tab created/closed,
//!   target attached, navigation complete, focus changed, browser stopped)
//!   come from `BrowserInstance::events()`.
//! - Per-target setup (dialog handlers, console capture, HAR): register an
//!   [`AttachHook`] with [`Browser::on_attach`]; it runs for every tab,
//!   popup and OOPIF before the target counts as ready.
//! - Already on for every page: `Page`, lifecycle events, `Network`, OOPIF
//!   auto-attach (flattened; each OOPIF is a registry target with its own
//!   `session_id` and `parent_session_id` = the page's), the 1280x800
//!   viewport. On the tab focused at launch only (Pyris parity; all tabs
//!   with `LaunchConfig::stealth_all_tabs`): focus emulation and the
//!   window-geometry script. Browser-wide: downloads to `<data>/downloads`,
//!   `clipboardReadWrite` + `notifications` granted. `Runtime` is *not*
//!   enabled (a detection signal; enable it where needed).
//! - Errors: [`BrowserError`]. `BrowserDead` means the browser is gone;
//!   the next `Browser::start` launches a new one (old pages stay dead).
//! - Timeouts: every command has one (`LaunchConfig::command_timeout`,
//!   default 60 s, `BROWSER_USE_CDP_TIMEOUT_S`); pass a short one where a
//!   real dialog may block the renderer.
//! - Endpoints: install handlers on a [`dispatch::Router`] from your own
//!   module; keep your state in your own struct via `DaemonState::ext`.
//!
//! # File ownership
//!
//! WP0 (core) owns this file and every top-level `.rs` here. Each package
//! owns its directory: WP1 `dom/`, WP2 `actions/`, WP3 `input/`, WP4
//! `capture/`, WP5 `stream/`, WP6 `net/` and `pages/`, WP7 `control/` and
//! `src/tools/browser.rs`. Every file already exists and is declared, so a
//! package never needs to edit a `mod.rs` it does not own; a package that
//! adds a file declares it in its own directory's `mod.rs`.

// WP0 core.
pub mod cdp;
pub mod cft;
pub mod daemon_state;
pub mod dispatch;
pub mod error;
pub mod extensions;
pub mod launch;
pub mod pyfmt;
pub mod session;
pub mod traits;

// Work packages (stubs until each lands; each package edits only its own
// directory).
pub mod actions; // WP2
pub mod capture; // WP4
pub mod control; // WP7
pub mod dom; // WP1
pub mod input; // WP3
pub mod net; // WP6
pub mod pages; // WP6
pub mod stream; // WP5

pub use cdp::{CdpClient, CdpError, Event, EventFilter, EventStream, SessionId, SessionScope};
pub use error::{BrowserError, Result};
pub use launch::{download_chrome_for_testing, find_chrome, kill_spawned_browsers, LaunchConfig, ProfileMode, ProxyConfig};
pub use session::{
    AttachHook, AttachedTarget, Browser, BrowserEvent, BrowserInstance, EvalOptions, NavigateOptions, Navigation, Page,
    TargetInfo, TargetRegistry, WaitUntil,
};
pub use daemon_state::DaemonState;
pub use dispatch::{Request, Response, Router};
pub use traits::{
    ActDispatch, Action, ActionCtx, ActionError, ActionResult, EnhancedNode, FrameSource, IndexSource,
    ParamKind, ParamSpec, SyntheticEntry,
};
