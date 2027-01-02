# Meccha Desktop: how it looks and behaves

The contract every part of the window follows. When code and this document
disagree, fix one of them. (The terminal has its own: [`docs/design/`](../docs/design/README.md).)

## What it should feel like

A quiet, finished desktop app that a person keeps open all day. The person's
words and Meccha's work are what you see; the app around them recedes. It is
as calm as the best chat apps, and recognisably Meccha: its logo, the faceted teal
fox, the plain way it speaks, and work you can follow and check.

1. **Content first.** No boxes around ordinary things. Replies are text on the
   page, not cards. A border or a surface has to mean something: it can be
   clicked, typed in, or lies above the rest.
2. **Quiet by default, detail on demand.** One line says what happened; a
   click shows all of it. Nothing important is only in a tooltip.
3. **Teal is Meccha's voice, and rare.** The send button, focus, links, the
   fox, a switch that is on. At most one filled teal thing on a screen. Green,
   amber and red are status and nothing else. No gradients, no glows, no
   coloured borders for decoration, no emoji as icons.
4. **Everything answers.** Every control has hover, pressed, focus-visible and
   disabled states. What takes longer than about 300 ms shows that it works;
   what takes longer than a second says what it is doing.
5. **Everything can be undone or is asked first.** Prefer Undo in a toast to a
   question. Ask only before something that cannot come back.
6. **Keyboard complete.** Every action works without a mouse, focus is always
   visible, Esc closes the top thing, focus returns to where it was.

## Tokens (`renderer/styles/tokens.css`)

Use tokens for every colour, size, space, radius, duration and layer. A raw
colour or a `z-index: 9999` in a part's stylesheet is a mistake. If a token is
missing, use the closest one and say so in your report.

- **Surfaces:** `--canvas` (window and sidebar) · `--bg` (main area) ·
  `--raised` (things you type in or press) · `--sunken` (code, wells) ·
  `--overlay` (menus, dialogs). Hover, press and selection are layers over any
  of them: `--hover`, `--press`, `--selected`.
- **Edges:** `--line` between parts, `--line-strong` for what floats,
  `--line-control` around what can be typed in or switched (3:1).
- **Words:** `--text` to read, `--text-2` for secondary, `--text-3` for
  metadata. All three reach 4.5:1 on every surface. Never dim words with
  opacity.
- **Type:** Geist for the interface and replies, JetBrains Mono for code,
  paths in code, and the terminal. Sizes only from the `--fs-*` scale; the
  conversation uses `--chat-size`. Weights 400, 500, 600. No letterspaced
  capitals. Sentence case everywhere: "New chat", not "New Chat".
- **Numbers that change** (timers, percent) use `.tnum`.
- **Space** in 4px steps. **Radius:** `--r-sm` controls, `--r-md` cards and
  menus, `--r-lg` message box, `--r-xl` dialogs; an inner corner is smaller
  than the one around it.
- **Motion:** `--t-fast` for hover, `--t-base` for things that appear,
  `--t-slow` for panels and dialogs, always with `--ease` or `--ease-out`.
  Move opacity and transform only. Streaming text never jumps or flickers. At
  most one thing on screen loops. `data-motion="reduced"` stops all of it.

## Components

`renderer/styles/components.css` and `renderer/js/ui/` have buttons, icon
buttons, chips, fields, switches, segmented controls, badges, keys, notices,
menus, dialogs, toasts, tooltips. Compose them; do not restyle them or build a
second one. Icons are Lucide through `icon(name, size)`: 16px in controls,
14px beside small text.

## The window

- One row at the top, 46px, is the title bar: it drags the window
  (`.drag`), and `--caption` keeps the corner free for the system's buttons.
  On macOS the traffic lights sit over the sidebar's top left (72px).
- Sidebar (folders and chats) · main area (chat or terminal) · activity panel
  on the right when asked for.
- Smallest window 720×520. Below about 900px the sidebar and the panel lie
  over the content instead of squeezing it.
- The conversation is one centred column, `--reading` wide.

## Words

- Say what happened and what to do next, in plain words, for a person who does
  not know what a session id, a PTY or a token is. Technical detail goes
  behind "Details".
- Buttons are verbs: "Open folder", "Try again", "Restart to update".
- Errors do not apologise and do not blame: "The model server is not
  answering. Check that it is running at http://…, then try again."
- No exclamation marks, no "Oops", no "simply", no marketing.
- Times are relative when recent ("3 min", "Yesterday"), dates when old.
