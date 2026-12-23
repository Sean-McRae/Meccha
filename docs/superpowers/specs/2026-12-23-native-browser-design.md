# Native browser (Pyris Browse in Rust) and the slash-command menu

## Intent

Give every Meccha agent, at any point, a whole browser: navigate, read, click,
type, log in, scroll, drag, upload, download, run JavaScript, watch the
network, look inside cross-origin frames, see the screen. WebSearch/WebFetch
stay for quick lookups; the browser removes their limits (JavaScript sites,
logins, bot walls, interactive apps).

The source is the owner's Pyris Browse (github.com/Sean-McRae/Pyris-Browse,
Python: daemon + browser-use engine + raw CDP input + reflex stream). It is
brought in **as is**: every capability, endpoint and action keeps its
behaviour. It is a capability, not a policy layer: no new judgement gates
(no blocking of logins, purchases, posting, forms) beyond Meccha's ordinary
tool permission modes that apply to every tool.

## Decisions (owner)

- Written in Rust, compiled into the `meccha` binary, a native tool. No
  Python, no sidecar daemon, no MCP hop.
- Full parity with Pyris: every `/start`-advertised action, every endpoint
  (`/start /act /state /shot /decode /diff /align /screencast /stream /apis
  /downloads /console /js /tabs /frames /focus /stop` and the rest in the
  router), stealth context, HAR capture, indexed DOM, raw CDP input,
  frame_id+selector, dialogs, downloads, uploads, PDF save, visual change
  waits, the reflex/policy stream, co-driver/owner lock semantics where they
  make sense in-process.
- Logins and profile behaviour as Pyris does them; nothing restricted.

## Shape (builder's call, stated)

- `src/browser/`: `cdp.rs` (Chrome DevTools Protocol client over
  `--remote-debugging-pipe`, fd 3/4, NUL-delimited JSON; sessions, events,
  bounded waits in handlers per Pyris's deadlock lesson), `launch.rs`
  (find Chrome: `PYRIS_CHROME_PATH`/config, PATH, Playwright cache, else
  download Chrome for Testing; headless when no display), `session.rs`
  (browser lifetime: lazily started, shared across the session, one tab per
  agent, closed on exit), then feature modules (dom index, input, frames,
  tabs, network/HAR, capture, stream).
- Tool surface: one `Browser` tool whose `action` mirrors the Pyris action and
  endpoint names with the same params, so Pyris's `/browse` contract (browse.md)
  becomes the tool description. Screenshots go to the model as images when it
  takes them.
- Interface: browser activity renders like other tools (action, url, short
  result); screenshots shown as a path.
- Tests: real headless Chromium against local fixture servers, mirroring the
  Pyris test suite; skipped cleanly if no Chrome is found. No provider traffic
  (mock provider only).

## Slash-command menu (bug)

Typing `/` must show the command list immediately, filtered live as the user
types (prefix and fuzzy match on name and description), navigable with arrows,
Tab/Enter to complete. Works in the inline composer everywhere a command can
be typed.

## Constraints

- No live traffic to the shared server (Arcane) or any model API.
- No AI attribution in commits, PRs or releases.
- Universal: no site-specific logic in Meccha; drivers are the model's own.
