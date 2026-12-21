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
5. **Every interaction is reversible or confirmed.** Dialogs default to the
   safe choice, show exactly what will happen, and collapse to one line
   recording the decision.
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

- ↑/↓ (or j/k) move, Enter confirms, number keys choose directly, Esc denies.
- Edit/Write dialogs preview the diff or new file content.
- After answering, the dialog is erased and replaced with one line, e.g.
  `  ⎿  Allowed once` / `  ⎿  Denied`.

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

## Command-line output

Subcommands (`doctor`, `config`, `sessions`, `mcp`, `agents`, `skills`,
`init`, `evolve`, `update`) and errors follow the same grammar outside the
REPL:

```
  ✓ Provider reachable    38ms  server 0.42.11      check rows: glyph, label,
  ✗ MCP broken                  not connected       time, muted detail
    spawning MCP command '/nonexistent/bin'         error detail (ERROR)
    Start the server, or …                          hint (MUTED)

  ✓ Ready · 4 checks passed · 627ms                 one summary line

  ✗ Session 'x' was not found                       top-level error (stderr)
    See saved sessions with `meccha sessions list`  hint when one is known
```

- Quiet success: one `✓` line, optionally one muted follow-up line.
- Lists are aligned tables with a muted header row; ids are shortened,
  times are relative (`2h ago`), long text is cut to the content width on
  a terminal and left whole when piped.
- Color only when stdout (or stderr, for errors) is a terminal and neither
  `NO_COLOR` nor `--no-color` is set. `--json` and `-p` outputs never
  contain ANSI, and `-p` writes only the answer to stdout.
- `--help` headers use `BRAND`, flags are bold, placeholders muted; every
  command ends with an Examples block where one helps.

## Writing

- Sentence case. No trailing periods on labels, hints, or headers.
- Verbs first: "Allowed once", "Saved to MECCHA.md", "Interrupted".
- Never blame the user. Errors say what happened and what to do next.
- Hints use lower-case key names: `esc to interrupt`, `ctrl+o to expand`.
