Browse the web to accomplish a goal end-to-end with the Browser tool.

You have a real Chrome/Chromium driven natively over the DevTools protocol (stealth context +
raw mouse/keyboard/touch). Everything goes through ONE tool, `Browser`: `action` is either an
endpoint name or an action name, and `params` carries that endpoint's query/body fields or that
action's parameters, exactly as listed in the contract:
`{"action": "navigate", "params": {"url": "https://example.com"}}`, `{"action": "shot", "params": {"clip": "0,0,400,300"}}`,
`{"action": "click", "params": {"index": 12}}`, `{"action": "js", "params": {"code": "document.title"}}`.
An optional top-level `timeout` is the request's own bound (seconds): an action's time limit, or a
read endpoint's `?timeout=`. The endpoint each tool action stands for is named below as
`METHOD /path` (`state` is GET /state, `act` is POST /act, and so on); every other action name is a
POST /act action.

Identity: automatic. The main agent owns the browser; every subagent is its own client id and is
admitted as a co-driver with a tab of its own (it may drive, but not end the session). The owner
lock keys on that id; a caller outside the lock gets `{error: 'locked'}` with the liveness fields
described under `heartbeat` below.

`start` (POST /start) answers with the whole surface: `actions` (names), `action_docs` (each
action's description and parameter names), `stream_ops` + `stream_op_docs` (what the `stream`
action answers and what each op does), `stream_client` (how to drive those ops), `endpoints`
(every endpoint with a one-line description), `keys`, `client_id`. Trust those over any prose here;
`help` returns this contract plus that live list.

Setup (idempotent):
1. Nothing to start by hand: the browser launches on the first action that needs it, is shared by
   every agent in this Meccha process, and closes when the process exits.
2. Call `start` yourself only to choose launch options or to re-read the contract: `har` (path),
   `proxy` (`"http://host:port"` or `{"server":...,"username":...,"password":...}`) to route
   through a proxy — the fix for IP-reputation soft-blocks; also the `MECCHA_BROWSER_PROXY` /
   `MECCHA_BROWSER_PROFILE_DIR` environment; `"headless": false` to open a real, visible Chrome window on
   this machine — e.g. to watch the session live or hand off a manual step (login, CAPTCHA) —
   instead of MECCHA_BROWSER_HEADLESS / `$DISPLAY`; only useful when a real display is attached. Its
   response advertises the authoritative `actions` and `keys` lists — trust them over this prose.
   A repeat `start` from the client that owns the live session is a no-op that returns the same
   contract (`already_running: true`, current `url`) — safe to call again to re-read the docs;
   `force: true` (or `stop` first) restarts.

Eyes:
- Every action's reply already shows what changed (or the new page), so most tasks need no separate
  look; `look: false` in its params leaves that out.
- `state` (GET /state) — the page as one line per control (`[12] button "Save" disabled`) and its
  text; `{"raw": 1}` gives the engine's own reply instead: url/title/indexed DOM and the fields
  described below. Act on elements by [index], or by `target`: a description (`Save`,
  `Delete Invoice 47`, `#id`). Cross-origin iframe
  contents are indexed too: interactive elements appear as synthetic indices (>= 100000) under
  `<cross-origin-frame>` headers — click{index}, input{index}, element_bounds{index} work on them
  directly. A synthetic index stands for a place in that frame (its selector and label) and keeps
  its number while both are the same; a stale one errors. For an element that changes both all the
  time, use frame_id+selector.
  Main-frame elements that are clickable only by a pointer cursor or a click-handler property
  (game tiles, cards, custom buttons the index misses) are listed the same way, under a
  `[clickable by cursor/handler ...]` header with `via=pointer|onclick`; `state` with
  `{"lite": 1}` lists them too with `via`.
  It also reports `soft_block_suspected` + `diagnostics` {failed_api_calls, skeleton_count,
  ready_state}: true means the shell loaded but same-origin data calls failed and skeletons
  remain — a bot-manager soft-block, not a slow page. Stop flailing; retry via proxy or give up.
- `state` with `{"lite": 1}` — the fast view: visible, unoccluded interactive elements of the
  main frame with viewport boxes ({tag,text,x,y,w,h,cx,cy,id?,role?}), from one native DOM walk in
  an isolated world (~10ms even on a 20k-node page, vs ~1s for the full build). Act on them with
  mouse_click{x,y}. Main frame only; `frames` says how many others exist — use the full `state`
  for [index] targets and cross-origin frame contents. It also lists `overlays`: layers sitting
  on top of the page (a modal, interstitial, consent banner, ad layer: fixed/positioned elements
  covering ≥25% of the viewport, or role=dialog) with their box, cover fraction and text — data,
  so a win/loss dialog swallowing your keystrokes is visible.
- `find` `{query, limit?}` — controls and text that match, anywhere in the document, each with its
  [index]; `read` `{query?, offset?, limit?, all?}` — the page's text as Markdown, or the sections
  about `query`. Both are cheaper than scrolling through `state`.
- `shot` (GET /shot) — screenshot; the image comes back to you with the JSON (which also names
  its path, plus `blank_suspected`). A full-viewport shot is served from the live frame store in
  ~60-120ms, showing everything the page did before the call (a JPEG; the JSON's `frame` gives `age_ms`) — a direct capture costs ~200ms per call.
  `fresh: 1` forces a lossless PNG capture when exact pixels matter; add `quality` (1-100) to any
  direct capture (`fresh`, `clip`, `clip_index`) for a JPEG at that quality instead — several
  times cheaper than PNG when you need a current frame but not lossless bytes (tile colours,
  sprites). A full-viewport shot also returns `visual`: `changed_since_last_shot`,
  `unchanged_shots` (consecutive near-identical shots) and `actions_since_visual_change` (actions
  run since the viewport last looked different); `state` carries the last two as `visual`. Data,
  not a verdict — a game screen that has not changed across many actions is for you to interpret.
  `marks: 1` draws every indexed element's `[index]` label and box onto the image (Set-of-Mark):
  what you see maps straight onto click{index}/input{index}, and the JSON's `marks` lists each
  drawn index with its viewport box. Combine with clip/clip_index/scale.
- If the browser behind the session dies (Chrome exited, its CDP connection gone), every call
  says so: an action replies `{ok:false, browser_dead:true, hint}` and `state` carries
  `browser_dead:true` — recovery is `stop` (POST /stop) then `start` (POST /start), then navigate
  again (page state is lost).
  Pass `clip: "x,y,w,h"` to capture a viewport rect, `clip_index: N` to capture indexed element
  N's box, `scale: 3` to draw it three times as large — one call replaces screenshot-then-crop for
  small text. A full shot is in the pixels mouse_click takes; any other says how to convert, in
  `coordinates`.
  Default to FEWER screenshots: every action already returns a CDP-level acknowledgment that the
  action landed (a non-`ok:false` response, `extracted_content`, the trusted-event report raw
  input actions return) — trust that instead of re-screenshotting after each step out of habit.
  `shot` stays fully available and unrestricted whenever visual confirmation is actually needed
  (an uncertain outcome, a CAPTCHA/visual challenge, the final check before claiming success) —
  this is guidance on default cadence, not a new restriction.
- `decode` (GET /decode) — QR/barcode/datamatrix decode of a region (same `clip: "x,y,w,h"` /
  `clip_index: N` as `shot`, omit both for the full viewport). Returns
  `{ok, found, results:[{format,payload,box}]}`. Use this instead of manually transcribing
  modules/bars by eye — per-element read accuracy compounds multiplicatively over hundreds of
  elements, so even a 90%-confident manual read is unreliable at any zoom; this decodes the
  actual payload directly, the way a phone camera scanner would.
- `diff` (GET /diff) `{shot_a: <path>, shot_b: <path>, threshold?: N, min_area?: N}` —
  structural pixel diff between two already-captured screenshots (paths from `shot`'s response
  or a `screenshot` action). Returns bounding boxes of every region that actually changed,
  sorted largest-first, plus a `heatmap_path` PNG with red outlines (returned to you as an
  image). Use this for the class of visual comparison a holistic "what is this" read
  structurally misses — mirror flips, 1-2px shifts, small recolors, before/after UI checks (did
  a toggle flip, did a canvas repaint) — instead of eyeballing two screenshots side by side.
- `align` (GET /align) `{img_a: <path>, img_b: <path>, y0?: N, x_min?: N, x_max?: N}` — find
  the x pixel offset where img_b (a template/piece image) best aligns inside img_a (a
  larger/background image); transparent pixels in img_b are excluded from the match score.
  Returns `{ok, x, score, y0, search_range, runners_up:[{x,score},...]}`. Use this for
  jigsaw/slider-style challenges (GeeTest v4 slider and clones, "slide to fit" puzzles):
  download/screenshot the background and the piece, call this to get the target x, then drag to
  it — do NOT hand-write pixel/PNG decoding logic for this, it is slow and error-prone by
  comparison.
- `js` (POST /js) `{code: "..."}` — JS WITH the return value back (the `evaluate` action does
  not return data). Pass `frame_id` (or `target_id`) to evaluate INSIDE a frame, cross-origin
  included. Both `js` and `evaluate` run in the SAME JS execution context across every call for
  the life of the page (reset only by navigation) — a bare top-level `const x = ...`/
  `let x = ...` on a second call throws `SyntaxError: Identifier already declared`. Always wrap
  in an IIFE `(function(){...})()` unless you actually want state (a helper function, a counter)
  to persist for later calls.
- `frames` (GET /frames) — every frame's frame_id/url; `focus` (GET /focus) — what has keyboard
  focus (check before send_keys); `tabs` (GET /tabs) — open tabs; `apis` (GET /apis) — HAR
  (flushed on demand): every XHR/fetch the site called, plus a `failed` list (status>=400 or
  empty JSON) — the soft-block evidence.
- `downloads` (GET /downloads) — every file the browser has downloaded this session, each with
  its real on-disk path and size; `apis` only sees XHR/fetch traffic, not files the browser
  actually saved (a generated invoice/report, an exported file). Read the path directly with your
  file tools.
- `console` (GET /console) — console.log/warn/error/debug output and uncaught JS exceptions,
  captured passively the whole session (not an on-demand query) — `js` can evaluate anything but
  can't show you what the page itself already logged. A second tab's output starts with the first
  `console` call there (which also returns what it had logged so far).
- GET /screencast (WebSocket) — a live push-based view of the page for a dashboard viewer over
  the optional loopback listener; not something you call as an action.
- `stream` (GET /stream) — the low-latency perceive/act channel (games, reaction/typing tasks,
  anything you'd otherwise poll): the latest pushed frame is kept in memory and JSON ops are
  answered without files. Call it with `{"action": "stream", "params": {"op": ..., ...}}`; over
  the loopback WebSocket, send `{"id":n,"op":...}` and every reply echoes your `id`. Ops: `ping`
  → {ts,frame,age_ms} (round trip + the latest pushed frame's own stamp — the cheapest possible
  liveness/latency check, no frame payload); `frame` → {frame,ts,w,h};
  `sample` {points:[[x,y],...]} → RGB of those viewport-px points on the latest frame;
  `region` {x,y,w,h,crop?} → {hash,mean,crop (b64 PNG when crop:true)};
  `motion` {x?,y?,w?,h?,threshold?,min_area?,window_ms?} → {regions:[{x,y,w,h,area}]
  largest-first, changed_fraction, scrolling, dt_ms}: what moved between the previous frame (or
  the oldest frame within window_ms, for slow movers) and this one — the player, a falling piece,
  an enemy, a cursor — with no per-game pixel calibration (`scrolling` true means most of the area
  changed: a camera pan, not objects);
  `wait_change` {x,y,w,h,timeout?,hash?} → blocks until that region's hash differs from
  `hash` (default: current) or timeout → {changed,hash,frame,elapsed_ms};
  `wait_stable` {x,y,w,h,quiet_ms?=80,timeout?} → blocks until the region has stopped
  changing for quiet_ms (an animation finished) → {stable,hash,frames,elapsed_ms} — read a
  board after this, and baseline a region with it before arming wait_change;
  `act` {action,params} → identical to an action call (same actions, same owner lock);
  `probe_install` {code, max?} installs YOUR sampler — a JS function `(t, n) => value` — to run
  on every animation frame in an isolated world the page's scripts cannot see (read a canvas
  via getImageData/readPixels, a DOM counter, anything), buffering up to max (600) results;
  `probe_read` {drain?=true} → {frames, elapsed_ms, samples:[[t_ms, value],...], err};
  `probe_stop`. Display-rate sampling (~60/s) without JPEG; a navigation clears it (reinstall).
  Every frame-based reply carries `frame` (id) and `age_ms`; a read older than ~500ms re-arms
  the screencast first, so a feed that went quiet after a navigation heals itself. A tick of
  wait_change → sample → act runs in ~20ms vs ~85ms for screenshot+decode+act, and wait_change
  replaces blind sleeps. Only reach for it when timing genuinely matters (a canvas game,
  anything frame-rate sensitive); actions, `state` and `shot` stay the right default otherwise.
- `fetch` (GET /fetch) `{url: ...}` — background HTTP GET with the browser's cookie jar
  (httpOnly included), server-side so CORS never applies: returns {status, url (after
  redirects), content_type, body (truncated at 200 KB), truncated}. The tab NEVER moves — poll
  status pages without disturbing the live page. Transport failure -> {ok:false, error}; a 404
  page is still ok:true.

Hands — every other action name runs one action (POST /act `{"action":"...","params":{...}}`).
Every successful call also returns `no_change_since_last_action`: true when this call's result
text is byte-for-byte identical to the immediately preceding SUCCESSFUL call's — false on the
first call of a session and whenever either side has no result text to compare, never an error.
True once is normal; true several times in a row on the same kind of call means stop retrying
it — try a different action, re-check `state`, or tell the user/caller you're stuck. (Distinct
from `history`'s `loop`/`repeating_cycle` below, which tracks repeated action+params shapes, not
result content.) The full action space:
- Batch: batch{steps,fast} — run an ORDERED list of other actions
  (`steps:[{"action":"...","params":{...}}, ...]`, same action/params shapes as a normal action
  call) in ONE tool call + CDP round-trip. Use this for a multi-step gesture (a paint stroke, a
  short sequence of game inputs) instead of one call per point/keystroke. Aborts on the first
  step that errors; the response is `{"ok":bool,"steps":[{"action":...,"ok":bool,...},...]}`
  covering every step actually attempted — steps after an abort are never run. Stealth timing
  (the WindMouse human-motion curve + jitter already built into mouse_move/click/down/up/drag) is
  preserved between steps by default, exactly as issuing each step as its own call; `fast:true`
  opts out for this call (forces an instant straight-line move) when evasion doesn't matter (a
  local canvas, a quick game). Steps that touch the page (click, input, fill, navigate, ...) take
  `target` like single calls, and the page settles between them; raw input runs back to back.
- fill{fields,submit?} — a whole form in one call: `fields` maps each field (its label, or [index])
  to a value: text, an option, true/false for a checkbox, a date as YYYY-MM-DD, a file path.
  `submit` names the button to click after, or true for Enter. Stops at the first field it cannot
  set and says which were set and which not reached.
- Page: navigate{url,new_tab}, go_back, switch{tab_id}, close{tab_id}, wait{seconds} or
  wait{for: "text"} / wait{gone: "text"}, scroll{down,pages,index}, screenshot{file_name?} (always persists a PNG and returns its path — the
  image comes back to you too — auto-names it uniquely if file_name is omitted, so firing
  several `screenshot` steps back to back inside one `batch` call, e.g. to catch a fast transient
  like a spinner or flash, gets one distinct file per call, never a collision), save_as_pdf, done
  (agent-internal completion marker).
- Indexed DOM (each `index` may be a `target` instead): click{index,force}, input{index,text,clear}, send_keys{keys: one key, a combination, or several apart by spaces}, upload_file{index,path},
  dropdown_options{index}, select_dropdown{index,text}, find_text, find_elements,
  a click waits up to 2 s until its element is in view, still, enabled and not covered, and is an
  error with the reason when it is not: nothing was clicked. `force: true` clicks by script
  whatever covers it.
  search_page{pattern} — in-page text search; the param is `pattern`, NOT `query`
  (`{"query":...}` fails validation with no obvious hint), search{query} — a BUILT-IN WEB search
  that navigates the tab to a search engine, not an in-page search (for in-page, use
  find_text/search_page instead), evaluate, read_file, write_file, replace_file (file actions for
  the agent FS).
- Geometry: element_bounds{index} → {x,y,w,h,cx,cy} in viewport px. Pierces iframes and CLOSED
  shadow roots, and survives pages that poison getBoundingClientRect — prefer it over any
  page-JS geometry. viewport_size → the coordinate space for all mouse actions.
- find_elements's `[N]` labels are its OWN result enumeration, NOT click/input's `index` —
  confirmed live as a real trap: an element find_elements lists at `[0]` can legitimately fail
  `click{index:0}`/`input{index:0}` with "Element index 0 not available" because it was never
  in the indexed-DOM map those actions read (a bare `<textarea>`/`<button>` with no other
  attributes is a common case). To actually act on something find_elements found, reuse its
  OWN selector with click/input's `frame_id`+`selector` (below) — this works for the MAIN
  document too, not just cross-origin iframes: pass the top-level entry's `frame_id` from
  `frames` (the one with no parent) alongside the same CSS selector.
- Raw input (trusted CDP events): mouse_move, mouse_click{x,y,button,clicks}, mouse_down/up,
  mouse_hold{x,y,index,seconds,button} — atomic press-hold-release that stays dead still while
  the button is down (PerimeterX reads periodic hold-jitter as the non-human tell, not the
  other way around), THE tool for "Press & Hold" human challenges; mouse_drag{x1,y1,x2,y2} —
  raw mouse events only (mousedown/mousemove/mouseup — no dragstart/dragover/drop); for a REAL
  HTML5 drag-and-drop (draggable="true" sources, dropzone listeners), use drag_native{x1,y1,x2,y2}
  instead — it drives Chromium's own drag machinery via CDP Input.setInterceptDrags +
  Input.dispatchDragEvent with a synthesized DataTransfer; same target resolver (index1/index2 or
  frame_id+selector pairs) as mouse_drag;
  mouse_wheel{x,y,dx,dy} (scroll-chains into whichever frame, incl. a cross-origin OOPIF,
  actually owns the point under x,y — same as a real mouse hovering a nested scrollable
  iframe — before falling back to the top-level page; reports the targeted frame_id when it
  redirected), touch_swipe{x1,y1,x2,y2}, touch_tap{x,y} (canvas games / touch-only UIs),
  key_press{key,modifiers}, key_hold{key,seconds}, type_paced{text,cps,jitter_pct} — types a
  full string with realistic pacing ENTIRELY inside one call (real per-character keydown/keyup,
  not bulk insertText); use this instead of repeated send_keys/key_press calls whenever a site's
  own inactivity/pause detection could be tripped by the real round-trip gap between separate
  tool calls (confirmed live: a typing-speed test reset from exactly that gap, not from typing
  speed). type_paced never clears existing text or repositions the caret — it types wherever the
  real browser caret already is. To guarantee end-of-text insertion, clear first
  (input{clear:true}) or send an explicit End key via key_press first.
  Every mouse action except mouse_wheel also accepts index, or frame_id+selector (below). Every
  mouse action AND key_press/key_hold also accept modifiers (any of alt/ctrl/meta/shift, e.g.
  modifiers=["shift"] for a shift-click) — folded with whatever is currently held via key_down.
  key_down{key,modifiers}/key_up{key} press-and-LEAVE-HELD a key or modifier (unlike key_hold,
  which auto-releases): everything issued between a key_down and its matching key_up — every
  other mouse or key action — automatically carries that held state (a held shift makes the next
  mouse_click report shiftKey with no modifiers param needed). Always pair key_down with key_up
  (try/finally shape, or one `batch` call) — an unmatched key_down leaves that key/modifier stuck
  held for the rest of the session.
- Keys into a frame: key_press/key_hold/type_paced accept frame_id (+ optional selector) to
  deliver keystrokes INTO an iframe (a game, emulator or editor that has nothing focused —
  `focus` says `BODY, nothing focused` in that case); every key result reports
  `focus: <element> | frame: <id|main>`, so a key that went nowhere is visible immediately —
  type_paced's JSON result carries the same string under `landing`, alongside
  chars_typed/chars_requested/elapsed_ms. An explicit selector that matches 0 or >1 elements in
  the frame raises an error ("matched nothing"/"matched N elements; narrow the selector") rather
  than silently focusing document order's first match — the same ambiguity check click/input
  already do (below); this is what to narrow if a duplicate-id page makes a key/type_paced call
  fail loudly instead of landing on the wrong (often stale/hidden) element.
- Cross-origin frames: click{frame_id,selector} and input{frame_id,selector,text,clear} reach
  elements inside OOPIFs the indexed DOM cannot enumerate (frame_id from `frames`); they resolve
  the point and dispatch trusted input there, reporting the landed {x,y}. input types via real
  per-character keydown/keyup (not one bulk insertText call) for the same reason type_paced
  does — a single bulk call can be insufficiently "real" for a framework's keystroke-level
  valueTracker-style change detection (React, in particular; issue #64). This path is also used
  silently whenever `index` resolves to a synthetic (cross-origin) index, so a controlled-form
  field inside an OOPIF gets the same real-keystroke treatment whether you reach it via
  frame_id+selector or via index. NOT just for OOPIFs: the same frame_id+selector path also works
  against the top-level document (pass the no-parent entry's frame_id from `frames`) — the
  general fallback whenever you have a CSS selector but no reliable index, e.g. an element
  find_elements found (see above). Every frame_id+selector resolver (click/input's mouse-target
  path and key_press/key_hold/type_paced's keyboard-focus path alike) requires the selector to
  match EXACTLY one element — if you self-assign a marker id to re-find an element across calls,
  remove it from EVERY matching node, not just the one you believe is current:
  `document.querySelectorAll(sel)` + `removeAttribute('id')` on each result. Clearing only the
  believed-current node leaves a stale/hidden element with the same id behind, and the next call
  that reuses the id becomes ambiguous (0 or 2+ matches) instead of cleanly resolving to the new
  element.
- wait_for_visual_change{index, or x,y+optional w,h; timeout_seconds, threshold} — react to a
  visual cue (a reaction-time test turning green, a spinner disappearing, a button becoming
  enabled) in ONE call via a pixel-polling loop, not a poll-and-decide round-trip per check.
  Works on any site since it samples rendered pixels, not DOM state. Returns
  changed/elapsed_ms/before/after; combine with mouse_click/key_press in one `batch` call to
  react at the moment of change rather than a model-reasoning-loop later.
- Recovery: stop_loading — abort a stuck/in-flight navigation, interrupt a currently-running
  script that's hogging the page's JS thread, and dismiss a blocking JS dialog
  (alert/confirm/beforeunload) WITHOUT restarting the session. Direct CDP, so it works even
  while `state` and other reads are timing out; a read timeout auto-calls it before returning its
  504, so a retry right after is the normal next move. It is NOT a guaranteed instant cure,
  though: a genuinely heavy page (lots of ad/tracking JS) can re-peg its own thread again right
  after being interrupted, and recovery can legitimately take real wall-clock time (minutes, in
  the worst case live on techcrunch.com) while that script activity runs its course — retry, but
  expect to possibly need to wait it out rather than treat one stop_loading as a guaranteed fix.
- JS dialogs (alert/confirm/prompt/beforeunload): default behavior is unchanged — accepted/
  dismissed instantly, same as always. dialog_mode{mode:"manual"} instead leaves the next dialog
  OPEN, surfaced on every `state` as `pending_dialog: {type,message}` (and `last_dialog` for the
  most recently resolved one, in either mode, for free on every poll) — `state` answers
  immediately from cache while one is pending rather than blocking on a DOM build the paused
  renderer can't finish. resolve_dialog{accept,text} then clicks OK/Allow (accept, default True)
  or Cancel (False), with `text` as the typed value for a "prompt" dialog's input. Switch back
  with dialog_mode{mode:"auto"}.

Memory & history (yours to use; the browser layer stores, never interprets):
- `memory` (GET /memory) `{key?}` / `memory` (POST /memory) `{key, value | append |
  delete:true}` — a persisted JSON store (DATA_DIR/memory.json) that survives `stop`→`start`, a
  dead-browser recovery and a restart. Keep whatever a long task needs to resume: the goal, a
  plan, a map of a game, what was already tried. `state` lists `memory_keys` on every poll. The
  tool reads when you pass only `key` (or nothing) and writes when you pass `value`, `append` or
  `delete`.
- `history` (GET /history) `{n: 50}` — your last n actions (action, params digest, ok, page url,
  ms) with a `loop` signal: `longest_identical_run` and `repeating_cycle` (shortest period, 2–6,
  that the tail repeats ≥3 times) over your model-issued action calls; scripted `stream`
  repetition is deliberate and reported separately as `loop_stream`. `state` carries the same
  `loop` signal for your last 30 action calls. Both are readable by the observer identity too.

Collaboration (a second, read-only observer process watching the same session):
- `observer_note` (POST /observer_note) `{"text":"..."}` — write-only mailbox a lock-exempt
  observer (the dashboard identity) uses to post a running commentary. You never call this
  yourself; it shows up for free as an `observer_note` field on your own next `state` once,
  right after the observer posts it — no separate "check messages" round trip. Treat it as a
  second pair of eyes' running read of the page, not an instruction.
- `handoff` (POST /handoff) `{"to":"<client id>"}` — transfer ownership of the LIVE session to
  another client WITHOUT killing it (unlike `start` with `force:true` or `stop`, which always
  kill-and-relaunch/kill the browser). `{"to": id, "co": true}` admits a co-driver instead (may
  drive, cannot end the session) and `{"to": id, "co": true, "remove": true}` revokes it; this
  Meccha session already admits its own subagents that way. Use a transfer only when
  deliberately passing a long-running task to another driving session on the same browser state;
  it does not affect the observer above, which never needs ownership since it only ever reads.
- `heartbeat` (POST /heartbeat) — liveness beacon for the owning client. The Browser tool sends
  it automatically on a fixed period (30s) for as long as this process owns the browser, so you
  never call it yourself. It exists so a REFUSED client can tell a dead owner from a busy one: a
  423 carries `owner_liveness` — `alive`, `unresponsive` or `unknown` — plus
  `owner_last_beat_s`, `owner_beats` and `heartbeat_interval_s`. `unknown` means the owner has
  never beat at all (a pre-heartbeat build, or not this tool), which is NOT the same as dead — do
  not seize on that alone. The same 423 carries `your_client_id`: your own id, which nothing else
  exposes. Send it to the owner to be admitted as a co-driver that may drive but not end the
  session.

Gotchas:
- "Press & Hold" human challenges (PerimeterX-style): one `mouse_hold{index, seconds:6}` call —
  do NOT hand-roll mouse_down/wait/mouse_up across separate calls.
- Hardened sites overwrite Element.prototype.getBoundingClientRect (it returns undefined).
  Use element_bounds / click{index} — CDP-level geometry, immune to the tamper.
- native <select>: use dropdown_options + select_dropdown; popup menus ignore synthetic clicks.
- Some sites reject JS .click() — use raw mouse_click. Canvas games need touch_swipe/touch_tap.
- Cloudflare Turnstile: its real checkbox sits in a second closed-shadow layer click{frame_id,
  selector} can't reach. Use raw mouse_click{x,y} at screenshot-derived coordinates instead.
- An element rendered anew has a new index. The old one is followed when exactly one element has its
  role and name, and the reply says which was used; otherwise it is an error and nothing is done.

Timing & reasoning discipline (capability-benchmark findings, not tool gaps —
no primitive fixes these; only changing how you approach the task does):
- Timed challenges (a countdown, an auto-advancing quiz, a spinner/animation shorter
  than ~2x your own perceive-decide-act round trip): don't loop
  screenshot→think→click→repeat and hope incremental speedups close the gap. Spend
  the FIRST attempt purely on timing reconnaissance (how long is the window, what
  does your round trip actually cost), front-load ALL perception+decision work, then
  fire one minimal-latency action referencing a pre-decided plan (the action step
  itself should require zero reasoning). If reconnaissance shows the round trip
  structurally cannot beat the clock, stop repeating that mode and switch (an
  untimed/practice variant, a different input method) — "be faster at the same loop"
  rarely closes a 2-3x gap; "run a different loop" does.
- Constraint-counting puzzles (minesweeper-likes, logic grids): track "remaining
  count after already-resolved neighbors" as an explicit named value you re-derive
  every time (`clue_value - count(already_flagged_neighbors)`), not an implicit
  mental subtraction — that's the exact off-by-one class of bug that loses otherwise-
  solved puzzles. Route any coordinate/index arithmetic repeated across many cells
  through `js` computation, not mental math under turn pressure.
- Dense per-element manual decoding (reading a QR/barcode/matrix code pixel-by-pixel,
  or any task needing hundreds of independent small reads): before transcribing,
  do the error-budget arithmetic — joint accuracy is p^N: even 90% per-element
  accuracy collapses toward zero over hundreds of elements with no visible
  redundancy to self-correct. If the estimate is bad, say so and stop rather than
  asserting a guess; read the macro-structure by eye (counts, finder patterns, quiet
  zones) but get the actual payload via `js` (e.g. a canvas pixel sampler script) or
  `decode` instead of eyeballing individual modules.

Verify before claiming success (screenshot or `js` proof). If running with a visible display,
the user is watching the Chrome window — narrate key steps in one line each. Finish with a
short report; `apis` if the site's API surface is interesting. `stop` closes the browser session
(a later action or `start` begins a fresh one).
