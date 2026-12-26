# Browser in brief

One call does one thing and answers with what it did: after an action you get the page's changes
(or the whole new page), dialogs, script errors, failed requests, downloads and new tabs. There is
no need to call `state` or `shot` after each step; look again only when the answer is not enough.
Work as a person at the screen does: see, decide, act, and go on from the answer.

The page is shown one control per line: `[12] button "Save" disabled`, `[31] textbox "Email" = "a@b.c"
invalid`, `[40] checkbox "I agree" unchecked`. What is laid out as a grid (a board, a seat plan) reads as rows, `·` being an empty place;
`[7] X` in it is a place you can click. The number is the element's `index`. It stays valid
while the element lives, also when you scroll. Text lines have no number; `# ` marks headings.

Say which element with `index` (from the page) or with `target`, a description of it:
`click {target: "Save"}`, `click {target: "Delete Invoice 47"}` (a word from its row picks one of many),
`input {target: "Email", text: "a@b.c"}`. A target is found anywhere on the page, scrolled to, and
waited for up to 2.5 s. If several match, nothing is done and you get the list.

- Go: navigate {url, new_tab?} (a web address, or `file://` for a file in the working or scratch folder), go_back, tabs, switch {tab_id}, search {query} (the web).
- Look: state (the page), read {query?, offset?} (its text, for articles and long pages), find {query}
  (controls and text anywhere on the page, with their index), shot {clip?: "x,y,w,h", scale?, full?, marks?}
  (a picture: for canvas, charts, images, layout; clip + scale zooms in, full: true is the whole page),
  shot {views: [{width: 390, height: 844}, {width: 1280, height: 800}, {js: "openMenu()"}, {click: "Close"}]}
  (several sizes or states in one call, a picture of each; the page stays as the last one left it). Coordinates in a full shot are
  the ones mouse_click {x, y} takes.
- Act: click, input {text, clear?}, fill {fields: {"Email": "a@b.c", "Country": "Canada", "I agree": true},
  submit?: "Create account"} (any kind of field, in one call), select_dropdown {text} (native or custom),
  upload_file {path}, send_keys {keys: "Enter" | "Control+a" | "Tab ArrowDown Enter"}, mouse_move (hover: menus stay open for the
  next click), mouse_drag / drag_native {target, to} (sliders and canvas / draggable cards),
  scroll {down?, pages?, index?}, find_text {text} (scrolls to it).
- Several steps at once: batch {steps: [{action, params}, ...]}. It stops at the first step that fails.
  Every picture taken among them is shown. steps, as views of shot, may be the path of a JSON file that holds them.
- See it move (a game, an animation, a drag): play {steps: [{action: "key_hold", key: "ArrowUp", seconds: 2},
  {action: "key_press", key: "space"}], seconds?}. Same steps as batch, answered with a strip of timed pictures,
  script errors, how often the page drew, and what an evaluate or shot among the steps said. key_down … key_up hold several keys at once.
  A page that draws too slowly for this machine is played on its own clock, also in a batch with a key held
  down, and the answer says so (clock: "own", "real", or "whole", which draws every step, asks play for one way). Sound, workers and timers set
  before go by real time.
- Wait: wait {for: "Payment received"}, wait {gone: "Loading"}, or {seconds}. Actions already wait for the
  page to come to rest, and say when a request is still open.

When something does not work the answer says why, and nothing was done unless it says so:
- covered: close what is on top (its buttons are named) and try again. `force: true` clicks by script.
- disabled: something else has to be done first, often a field marked invalid or required.
- "no visible change": the click landed and the page did not react. See `console` and `apis`, or try
  another way in.
- a picture instead of text ("there is a canvas or video"): use shot, then mouse_click {x, y}.

When only the user can go on (a code sent to them, a CAPTCHA, a payment to confirm), ask them, and carry on
from `state` once they answer.

JavaScript with its value back: js {code}. JS dialogs are answered OK by themselves; dialog_mode
{mode: "manual"} leaves the next one for resolve_dialog {accept, text?}.

More, when you need it: help {about: "NAME"} for any action or endpoint (parameters and known
traps), help {about: "gotchas" | "eyes" | "hands" | "timing" | "memory" | "collaboration" | "setup"},
help {about: "all"} for everything.
