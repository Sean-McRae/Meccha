# Meccha interface design

This is the contract every terminal surface follows. When code and this
document disagree, fix one of them.

## Principles

1. **One calm column.** Everything is left-aligned at two columns under a
   bullet. No centered text, no decorative boxes around ordinary output.
2. **Quiet by default, detail on demand.** Show the one line that matters;
   collapse the rest behind `… +N lines (ctrl+o to expand)`. Full detail is
   always one keystroke away, in the transcript viewer.
3. **Accent means Meccha.** The brand teal marks Meccha's own voice: the
   assistant bullet, the prompt chevron, the selection pointer, and the
   spinner. Status colors (green/red/amber) mean status and nothing else.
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
| `BRAND` / `BRAND_BRIGHT` | Meccha's voice: assistant bullet, chevron, pointer, spinner |
| `TEXT` | Primary text (terminal default foreground) |
| `MUTED` | Secondary text, hints, metadata, collapsed counts |
| `SUBTLE` | Rules, gutters, borders, tree connectors |
| `SUCCESS` / `ERROR` / `WARNING` | Status only |
| `LAVENDER` | Questions and dialogs that need the user |
| `DIFF_ADD_BG` / `DIFF_DEL_BG` | Diff line backgrounds |

Glyphs live in `theme::glyph`. Never hard-code a bullet or check mark.
Layout width is `theme::content_width()` (terminal width capped at 120).
Paths are shown with `theme::display_path` (relative to the working
directory) and fitted with `theme::fit_path`.

## Transcript grammar

```
> refactor the parser and run the tests          user turn (muted, on a faint band)

● I'll start by reading the parser.              assistant prose (● in BRAND)

● Read(src/parser.rs)                            tool call: ● Name(target)
  ⎿  Read 214 lines                              result summary under ⎿

● Update(src/parser.rs)
  ⎿  Updated src/parser.rs with 3 additions and 1 removal
      41    fn parse(&self) {                     diff: line numbers + colored bands
      42 -    let x = old();
      42 +    let x = new();
      43 +    check(x);

● Bash(cargo test)
  ⎿  test result: ok. 63 passed
     … +12 lines (ctrl+o to expand)

● Task(Audit error handling)                     subagent: live tree, then summary
  ⎿  Read(src/error.rs)
     Grep(unwrap\()
     +6 more tool uses
  ⎿  Done (8 tool uses · 41s)

✻ Thought for 4s (ctrl+o to show thinking)        thinking, collapsed after it ends
```

Thinking streams as a dim, rolling preview in the live region while it
happens, then collapses to one line in scrollback. Full thinking is in the
transcript viewer (and printed inline with `--verbose`).

Interrupts read `  ⎿  Interrupted · What should Meccha do instead?`
("Interrupted" in `ERROR`, the rest muted). Edit headers say `Update(path)`,
or `Create(path)` for new files. Read results say `Read N lines`; Write says
`Wrote N lines to path` followed by a short preview; Edit says
`Updated path with N additions and M removals`. Diffs use a line-number
gutter, a `+`/`-` sign, and full-row `DIFF_ADD_BG`/`DIFF_DEL_BG` bands with
word-level emphasis (`DIFF_*_WORD`) on paired lines. On 256-color or
16-color terminals, drop backgrounds and color only the sign and text.

- The bullet of a tool call is muted while running, green on success, red on
  error. Assistant prose bullets are `BRAND`.
- Tool headers use the friendly verb where one exists (`Update` for
  Edit/MultiEdit, `Write`, `Read`, `Search` for Grep/Glob, `Fetch`, `Web
  Search`, `Task` for Agent) followed by the target in parentheses.
- Results show at most a few lines and end with
  `… +N lines (ctrl+o to expand)` when collapsed.
- Errors render in `ERROR` under `⎿` with the first meaningful line.
- A blank line separates top-level blocks; nothing inside a block.

## Live region

Everything that is still happening lives in a live region at the bottom of
the screen, redrawn in place, never in scrollback: the spinner, a rolling
thinking preview, running subagents (one row each with their latest
activity), and the steering composer. When something finishes it is printed
once, permanently, into scrollback.

## Live status line

```
✻ Reticulating… (12s · ↓ 1.4k tokens · esc to interrupt)
```

Spinner glyph and verb in `BRAND`; parenthetical `MUTED`. When the user types
while a turn runs, the status line yields to the steering composer:
`❯ typed text   enter to queue · esc to interrupt`.

## Composer

```
╭──────────────────────────────────────────────────────────────────────╮
│ ❯ Ask Meccha anything…                                                 │
╰──────────────────────────────────────────────────────────────────────╯
  ? for shortcuts                          ⏵⏵ accept edits · shift+tab
```

- Full content width, rounded, `SUBTLE` border. The border tints with the
  input mode: `MODE_SHELL` when the line starts with `!`, `MODE_MEMORY` for
  `#`. The footer shows the permission mode when it is not default:
  `⏵⏵ accept edits on (shift+tab to cycle)` in `MODE_ACCEPT`,
  `⏸ plan mode on (shift+tab to cycle)` in `MODE_PLAN`,
  `⏵⏵ bypass permissions on` in `MODE_BYPASS`.
- The placeholder rotates through example prompts (`Try "refactor @file"`).
- Context is shown only when it matters:
  `Context left until auto-compact: 18%`, in warning color below 20%.
- Footer line: shortcut hint on the left, mode / context on the right.
- After submit, the composer is replaced in scrollback by the user turn echo.

## Dialogs

Permission and question dialogs are arrow-key menus:

```
╭─ Bash command ───────────────────────────────────────────────────────╮
│                                                                      │
│   cargo test --all                                                   │
│   Run the full test suite                                            │
│                                                                      │
│   Do you want to proceed?                                            │
│ ❯ 1. Yes                                                             │
│   2. Yes, and don't ask again for cargo test commands                │
│   3. No, and tell Meccha what to do differently (esc)                │
│                                                                      │
╰──────────────────────────────────────────────────────────────────────╯
```

- One layout for every dialog: `LAVENDER` frame titled by kind (`Bash
  command`, `Edit file`, `Create file`, `Overwrite file`, `Fetch`, `Web
  search`, `Subagent`, `MCP tool`, `Ready to code?`), the minimum content to
  decide, a bold question, numbered choices. No "requires approval" line: the
  frame already says it. Only informative reasons (ask rules, writes outside
  the workspace, hook reasons) appear, in `WARNING`.
- Previews: Bash shows the command and its description (muted); Edit shows a
  numbered diff with `DIFF_*_BG` bands; Write shows the new file (or a diff
  when overwriting); plans render light markdown. Long previews end with
  `… +N lines`, and the dialog always fits the screen height.
- Focus starts on `Yes`; the pointer `❯` and focused label are `BRAND_BRIGHT`,
  numbers and descriptions `MUTED`.
- ↑/↓ (j/k, Tab) move, Enter confirms, number keys choose directly, `y`/`n`
  jump to Yes/No, Esc denies, Ctrl+C denies and interrupts the turn.
- Option 2 names the exact session grant: `for cargo test commands`, `for
  this exact command` (pipes, lists, redirects), `Yes, allow all edits this
  session` (workspace files), `for fetches from docs.rs`.
- Option 3 is editable: typing (or focusing it) opens an inline note that is
  returned to the model with the denial (tool result starts `User denied`).
- Questions (AskUserQuestion) use the same frame: header as title, `1/3`
  progress on the right, options with muted descriptions, multi-select
  checkboxes (`☐`/`☒`, space toggles), and an `Other` row for free text. A
  key-hint footer sits under the frame.
- After answering, the dialog is erased and replaced with one line:
  `  ⎿  Allowed once`, `  ⎿  Allowed · won't ask again for cargo test
  commands`, `  ⎿  Denied · "use pnpm instead"`, `  ⎿  Auth: OAuth`.
- Without a TTY (or when raw mode is unavailable) dialogs fall back to a plain
  numbered prompt.

## Keyboard

| Key | Where | Action |
| --- | --- | --- |
| Enter | composer | send |
| \ + Enter, Alt+Enter | composer | newline |
| Esc | running turn | interrupt |
| Esc | composer | clear input |
| Ctrl+C | composer | clear input; press again on empty input to exit |
| Ctrl+D | composer (empty) | exit |
| Shift+Tab | composer | cycle permission mode |
| Ctrl+O | composer | open transcript viewer |
| Ctrl+L | composer | clear screen |
| Ctrl+R | composer | search history |
| ↑ / ↓ | composer | history |
| Tab | composer | complete command or @file |
| ? | empty composer | shortcuts |

## Transcript viewer and subagents

`Ctrl+O` (and `/transcript`) opens a full-screen viewer on the terminal's
alternate screen. `/subagents` opens the subagent browser:

- A list of subagents with status, type, description, tool count, duration.
  ↑/↓ select, Enter opens the subagent's full session (thinking, prose, every
  tool call and result), Esc/q goes back, `/` searches.
- Viewers scroll with ↑/↓, PgUp/PgDn, g/G, and restore the screen exactly on
  exit.

## Writing

- Sentence case. No trailing periods on labels, hints, or headers.
- Verbs first: "Allowed once", "Saved to MECCHA.md", "Interrupted".
- Never blame the user. Errors say what happened and what to do next.
- Hints use lower-case key names: `esc to interrupt`, `ctrl+o to expand`.
