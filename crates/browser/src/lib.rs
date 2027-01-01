//! The native browser, driven over the Chrome DevTools Protocol with no
//! sidecar process. The contract (every endpoint and action) is
//! `control/browse.md`.
//!
//! # Layers
//!
//! ```text
//! src/tools/browser.rs  the Meccha `Browser` tool
//!   │
//! control ── /start /act /stop, owner lock, bounded_read, memory/history
//!   │  dispatch::Router: Request -> Response, the contract route table
//!   │
//! dom · actions · input · capture · stream
//! net, pages        coupled only through traits.rs:
//!                         IndexSource, ActDispatch, Action
//!   │
//! daemon_state ── `S`, the four locks, per-package state (`ext`)
//! pyfmt ───────── Python repr/round/json.dumps semantics for wire text
//! session ─────── Browser (lazy, one per process) -> BrowserInstance (one
//!   │             Chrome) -> Page (one tab, one flattened CDP session);
//!   │             target manager task: registry, per-target setup, hooks,
//!   │             BrowserEvent bus, agent focus
//! launch ──────── find Chrome, browser-use + Meccha flags, profile, data dir,
//!   │             extensions (extensions.rs), Chrome for Testing (cft.rs),
//!   │             spawn on --remote-debugging-pipe
//! cursor ──────── what a visible window shows of the agent's input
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
//!   deadlock the contract hit is impossible, but an unread stream does grow:
//!   drop streams you no longer need. Lifecycle signals (tab created/closed,
//!   target attached, navigation complete, focus changed, browser stopped)
//!   come from `BrowserInstance::events()`.
//! - Per-target setup (dialog handlers, console capture, HAR): register an
//!   [`AttachHook`] with [`Browser::on_attach`]; it runs for every tab,
//!   popup and OOPIF before the target counts as ready.
//! - Already on for every page: `Page`, lifecycle events, `Network`, OOPIF
//!   auto-attach (flattened; each OOPIF is a registry target with its own
//!   `session_id` and `parent_session_id` = the page's), the 1280x800
//!   viewport. On the tab focused at launch only (the contract parity; all tabs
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
//! The core owns this file and every top-level `.rs` here. Each package
//! owns its directory: the dom package `dom/`, the actions package `actions/`, the input package `input/`, the capture package
//! `capture/`, the stream package `stream/`, the net package `net/` and `pages/`, the control package `control/` and
//! `src/tools/browser.rs`. A package that adds a file
//! declares it in its own directory's `mod.rs`.

// The core.
pub mod beside;
pub mod cdp;
pub mod host;
pub mod kept;
pub mod cft;
pub mod cursor;
pub mod daemon_state;
pub mod dispatch;
pub mod error;
pub mod extensions;
pub mod graphics;
pub mod launch;
pub mod pyfmt;
pub mod session;
pub mod traits;

// Work packages (stubs until each lands; each package edits only its own
// directory).
pub mod actions; // The actions package
pub mod capture; // The capture package
pub mod control; // The control package
pub mod dom; // The dom package
pub mod input; // The input package
pub mod net; // The net package
pub mod pages; // The net package
pub mod sight; // What happens in all tabs
pub mod stream; // The stream package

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
    ActDispatch, Action, ActionCtx, ActionError, ActionResult, EnhancedNode, IndexSource,
    ParamKind, ParamSpec, SyntheticEntry,
};
