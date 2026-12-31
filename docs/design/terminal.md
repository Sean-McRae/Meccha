# The terminal: principles and form

## Principles

1. **One calm column.** Everything is left-aligned at two columns under a
   bullet. No centered text, no decorative boxes around ordinary output.
2. **Quiet by default, detail on demand.** Show the one line that matters;
   collapse the rest behind `… +N lines (ctrl+o to expand)`. Full detail is
   always one keystroke away, in the transcript viewer.
3. **Accent means Meccha.** The brand teal marks Meccha's own voice: the
   assistant bullet, the prompt chevron, the selection pointer, and the
   glow on the line. Status colors (green/red/amber) mean status and nothing else.
4. **Terminal-native text.** Primary text uses the terminal's own foreground
   (`theme::TEXT` emits SGR 39), so light and dark terminals both work.
   Secondary text is `MUTED`; structure (rules, gutters) is `SUBTLE`.
5. **Every interaction is reversible or confirmed.** Dialogs show exactly
   what will happen, say exactly what "don't ask again" covers, and collapse
   to one line recording the decision.
6. **Respect the terminal.** Honor `NO_COLOR`, non-TTY output, narrow widths
   (down to 40 columns), resizes, and wide (CJK/emoji) characters. Never
   leave the cursor hidden or the terminal in raw mode.

## Tokens (`src/theme.rs`)

| Token | Use |
| --- | --- |
| `BRAND` / `BRAND_BRIGHT` | Meccha's voice: assistant bullet, chevron, pointer, the glow on the line |
| `TEXT` | Primary text (terminal default foreground) |
| `MUTED` | Secondary text, hints, metadata, collapsed counts |
| `SUBTLE` | Rules, gutters, borders, tree connectors; never words |
| `SUCCESS` / `ERROR` / `WARNING` | Status only |
| `LAVENDER` | Questions and dialogs that need the user |
| `MODE_VOICE` | The microphone is open, and speech on the waveform; nothing else |
| `DIFF_ADD_BG` / `DIFF_DEL_BG` | Diff line backgrounds |

Tokens are named by their dark-terminal value; what a token looks like comes
from one place, `theme::rgb` (`src/theme/look.rs`): the user's theme, light or
dark and background worked out against the terminal. There is one answer to
"is it light?" (`theme::light_background`), and nothing else may ask.

- **How it knows.** A session asks the terminal for its background as it
  starts (OSC 11, `src/theme/backdrop.rs`) and goes on without waiting: a
  thread takes the answer in while the session is prepared, and keys typed
  meanwhile reach the composer. Later answers are recognized by whoever reads
  the keyboard then. The answer is remembered per terminal
  (`terminals.json`), so the next first paint and commands that only print
  are right at once. A terminal that says nothing: `MECCHA_THEME=light|dark`,
  then `COLORFGBG`, then dark.
- **Readable everywhere.** Words have a contrast of 4.5:1 and marks 3:1 on
  the background they stand on, in 24-bit and in 256 colors; where a
  terminal's color is known, tokens are moved just far enough
  (`color::readable`). A test computes it for every theme, both forms, every
  named background and the backgrounds of common terminals.
- **A background brings its text.** Whatever paints a background also sets
  the text color on it: the canvas, the band behind your messages
  (`theme::BAND`), diff bands. Asking for the light form on a dark terminal
  (or the other way round) paints the theme's own background; choosing a
  background decides whether the form is light or dark.
- **Fewer colors.** `color::rgb_to_256` is the only way down to 256. Below
  truecolor, diff bands become a green/red foreground; with sixteen colors
  no background is painted at all.

### Themes (`src/theme/characters.rs`)

A theme is a character: a palette with a light and a dark form, a working
mark, the glyphs of a voice and the fox's coat.

| Theme | Palette | Working mark | Voice | Fox |
| --- | --- | --- | --- | --- |
| `fox` | teal, amber | a tail sweeping round `⠁⠉⠙⠸⠴⠤⠄` | blocks | teal |
| `paper` | ink, quiet | `·•●•` | a thin line `⡀⡄⡆⡇` | ink, an amber gem |
| `signal` | blue, orange | `◐◓◑◒` | blocks | blue, orange |
| `terminal` | the terminal's sixteen colors | `\|/-\` | `_.:-=+*#` | none |

`signal` tells outcomes and roles apart without red and green (a test looks at
it as people without one kind of cone do). `terminal` never paints a
background. The first themes (`midnight`, `graphite`, `forest`, `plum`,
`ocean`) are backgrounds now that go with any theme; settings that name them
keep their look.

`/appearance` (also `/theme`) opens one dialog: `↑↓` theme, `←→` light or
dark, `b` background, `m` motion. Each key is used at once, on the sample
beside the list and on the dialog itself; Enter keeps it, Esc brings back what
was. In words: `/appearance paper light`, `/appearance #102a3a`,
`/appearance motion off`, `/appearance screen-reader on`. Only the user's own
settings hold any of it, never a project's.

A color between two roles is `theme::blend`, a run of them
`theme::gradient`: 16 steps in 24-bit, 4 in 256 colors, one role below that.

## Motion (`src/motion.rs`)

At most one thing on a screen loops: the glow on the line above the prompt, or
the working mark where there is no such line. Everything that is redrawn on its own asks `crate::motion`:

| Setting | What moves |
| --- | --- |
| `full` | Everything: the working mark, the fox, the waveform, the browser cursor's glide |
| `subtle` | Colors may change, nothing travels. The default over ssh |
| `off` | Nothing, only the elapsed time is redrawn, once a second |

`motion` in the user's config, `MECCHA_MOTION` for one start;
`MECCHA_NO_ANIMATION=1` still means off. The variables are read as the program
starts, so a project's settings cannot change them. `motion::travels()` asks
whether something may move from place to place, `motion::tick()` how often a
working row is drawn again; `theme::working_mark` and `theme::working_row`
already follow both. Where nothing moves there is no timer, and no key, output
or browser action waits for a picture.

`"screen_reader": true` (or `MECCHA_SCREEN_READER=1`) is for people who listen:
motion off, no boxes, rules, fox or running counts, no agent panel until it is
used, and a reply is written a paragraph at a time instead of being redrawn as
it streams. The terminal's cursor stays visible.

## Glyphs and width

Glyphs live in `theme::glyph`. Never hard-code a bullet or check mark.
Layout width is `theme::content_width()` (terminal width capped at 120).
Paths are shown with `theme::display_path` (relative to the working
directory) and fitted with `theme::fit_path`.

## Keyboard

| Key | Where | Action |
| --- | --- | --- |
| Enter | composer | send |
| \ + Enter, Alt+Enter, Ctrl+J | composer | newline |
| Esc | running turn | interrupt |
| Esc, Esc | composer | clear input (recoverable with ↑) |
| Ctrl+C | composer | clear input; press again on empty input to exit |
| Ctrl+D | composer (empty) | exit |
| Shift+Tab | composer, running turn | cycle permission mode (applies to the running agent's next tool call) |
| Ctrl+O | composer, running turn | open transcript viewer (live during a turn) |
| ←/→, Home/End, Alt+←/→ (Alt+B/F), Ctrl+A/E/B/F, Delete, Ctrl+D | every text field | move and delete at the cursor |
| Ctrl+W/U/K, Ctrl+Y | every text field | cut word / to line start / to line end; put the cut back |
| ↑ / ↓ | multi-line draft | move between lines (idle: then history) |
| Shift+Enter | terminals that report it (kitty protocol, modifyOtherKeys) | newline (idle and mid-turn) |
| Ctrl+Z | composer, running turn, dialogs, viewer and subagent view | suspend; `fg` brings Meccha back with the draft |
| ↓ | empty composer, agents running or asleep | focus the agent panel (idle: open `/subagents`) |
| ↑ / ↓, Enter, Esc | agent panel | select, view session, back to composer |
| Ctrl+G | composer, running turn | open the oldest thing that needs you |
| Ctrl+T | every text field except masked ones, once `/voice` is set up | talk; again to finish (held: let go to finish) |
| Enter, Ctrl+T | while speaking | finish; never sends or answers |
| Esc, Ctrl+C | while speaking | cancel the dictation only; Ctrl+Y puts its words back |
| any other key | while speaking | finish, then the key does what it always does |
| Tab | composer with words to check | go to the next one; typing replaces it |
| Space | agent panel | peek at the selected agent |
| 1–9, y / n | agent panel, peeking | answer the question; approve or deny the held action |
| Ctrl+X, Ctrl+X | agent panel | stop the selected agent |
| Tab | permission dialog option | attach a note to that answer |
| y / a / n | permission dialog | the row with that letter, when the letter stays alone for 400 ms; followed by text, both are the start of a note |
| Enter | subagent view | steer the agent (queued until its next model call) |
| Ctrl+C, Ctrl+C | subagent view (empty draft) | stop the agent |
| Esc | subagent view | back (the draft is kept) |
| ↑ | subagent view, empty draft | take the newest queued message back |
| ← / →, Tab / Shift+Tab | subagent view, empty draft | previous / next agent |
| PgUp / PgDn, Home / End | subagent view (Home/End: empty draft) | scroll |
| Ctrl+L | composer, running turn | clear screen |
| Ctrl+X Ctrl+E | composer, running turn | open the draft in `$EDITOR` |
| Ctrl+_, Ctrl+X Ctrl+U | composer, running turn | undo |
| Ctrl+R | composer, running turn | search history |
| ↑ / ↓ | composer | history |
| Tab | composer | complete command or @file |
| ? | empty composer | shortcuts |

Unknown or unsupported escape sequences (F-keys, focus reports, Linux
console and rxvt encodings, over-long CSI) are consumed whole and never
reach a draft as text; the pieces of a sequence may arrive up to 75ms apart.

## Exiting

Every way out of the REPL (Ctrl+C twice, Ctrl+D, `/exit`, a queued `/exit`,
an input error, SIGTERM/SIGHUP/SIGQUIT) ends with the same muted line once
the session has messages: `Session saved · meccha -r <id> · 12k tokens`.

## Writing

- Sentence case. No trailing periods on labels, hints, or headers.
- Verbs first: "Allowed once", "Saved to MECCHA.md", "Interrupted".
- Never blame the user. Errors say what happened and what to do next.
- Hints use lower-case key names: `esc to interrupt`, `ctrl+o to expand`.
