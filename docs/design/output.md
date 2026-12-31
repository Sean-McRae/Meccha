# Command output and dialogs

## Command output

Keys typed while a slash command runs are not echoed into the transcript;
they wait and land in the composer when it opens (an editor a command
opens gets the terminal as the user had it).

Every slash command uses the same grammar (`views.rs`): a bold heading,
key/value rows (`out_kv`, paths middle-ellipsized, prose wrapped under the
value column; styled values such as `/doctor` checks wrap too) or
two-column lists (`out_list`, one line each; when the description column
is narrower than 40 columns descriptions wrap inside it, and below 60
columns each description goes on its own indented line under the name, so
narrow terminals never cut them), and at most one muted note. Confirmations are `✓ …`, failures `✗ …`, empty states a single
muted line (`No todos · …`). Commands that choose one thing (`/model`,
`/appearance`, `/permissions`, `/resume`, `/rewind`, `/memory`, `/config`) open an arrow-key
picker with the current item marked `✓`; Esc changes nothing and prints
nothing (no "Kept …" or "… cancelled" lines). Choosing another background in
`/appearance` clears the screen and repaints the header, the echo of the
command, and the result.
`/model` with a single model prints it and how to use another
(`/model <id>`) instead of a one-row picker. `/resume` lists other sessions
(never the current one); rows whose titles repeat add their latest prompt
and exact time. `/todos` heads its checklist with `Todos  3 of 5 done`;
`/goal` shows `Goal  1 of 3 met`, the goal, its criteria, `Next` and
`Blocked by`. `/tasks` lists background commands, one row each (`● bg_1
Watch build · running · 4m 12s`, `✓ … · exited 0`, `✗ … · exited 1`, muted
`· stopped`) with the last line each printed under it, and how to stop one;
`/tasks stop [id]` stops a command and everything it started (the only
running one when no id is given). `/cost` rounds to cents (`$0.67`; four
decimals only below a cent). Slow commands (`/compact`)
show the working row.

- `/rewind` lists every prompt of the live conversation, newest first
  (`14:02 · prompt` and the files changed since, or `no file changes
  since`). Choosing one asks what to restore: with file changes, `Restore
  code and conversation` / `Restore conversation only` / `Restore code only`
  / `Never mind`; without, `Yes, rewind the conversation` / `Never mind`.
  Rewinding the conversation removes that prompt and everything after it
  (a snapshot record in the session log) and puts the prompt back in the
  composer. Code-only restores tell the model which files changed. The
  result is one `✓ Rewound to before "…" · conversation and 3 files` line
  whose prompt is cut to the terminal width. `/rewind <n>` undoes the newest
  n file changes.
- The list of file changes and their backups live in the session's folder
  (`checkpoints/index.json`), so a resumed session (`meccha -c`) can `/undo`
  and `/rewind` what it changed before. Each entry also records what the
  file was right after Meccha's change (after any formatter hook): when the
  file is something else now, someone else changed it, so it is left alone
  and named (`Left app.py alone · changed since Meccha's edit, and undoing
  would lose that`). `/undo force` undoes it anyway and keeps a copy under
  `checkpoints/replaced/`. An entry goes only once it is undone.
- `/diff` lists `M`/`A`/`D`/`R` for tracked changes and `?` (muted) for
  untracked files. Untracked binaries (git's rule: a NUL in the first 8000
  bytes) and files under a directory tagged with `CACHEDIR.TAG` are left out
  and counted in one muted note (`3 untracked files not shown (binary or
  cache)`); tracked binaries still show.

`!` shell output and `#`
confirmations sit under the echo with `⎿`. While a `!` command runs the
working row says so; Esc prints `⎿  Interrupted`.
Output shows the first lines (stderr tail kept), `… +N lines`, `Exit code N`
in `ERROR` when non-zero, and `Full output: <path>` when it was saved.

Errors from slash commands use one shape: `✗ What happened` (capitalized,
raw provider text reduced by `friendly_error`: context such as "the
provider refused the request (…)" dropped, JSON bodies reduced to the
server's message whatever its shape) and, when a next step is known, one
muted line under it in REPL words (`/provider`, `/doctor`, `/resume`, never
`meccha …` subcommands):

```
  ✗ Authentication failed: invalid x-api-key
    Nothing was saved · /provider to try another key
```

### Provider setup and settings

`/provider` (alias `/login`) connects a provider in one framed dialog,
`Connect a provider`: where prompts go (`Anthropic API`, `OpenAI API`, `A
server on this machine`, `Another server`), then the key or address, then
the model. Local servers (Ollama, LM Studio, llama.cpp, vLLM on their
default ports) are probed while the first question is open and listed
`running · 2 models` first, or `not running`; `Another address` takes a URL
(`localhost:11434/v1` gets `http://`). The key step offers `$VAR` when it
is set in this shell, `Keep the current key` for the same server, a masked
`Paste a key` row (`•` per character; the config file is written `0600`),
and for custom servers `No key` and a variable name. The server is checked
before anything is saved: a 401/403 saves nothing; an unreachable server is
saved with `Saved anyway · start the server, then /model to pick a model`.
A reachable one with several models opens `Select model`. Success is one
line, `✓ Connected to Ollama · llama3.1 · saved to <config file>`, and the
running session switches over (subagents already running keep theirs). Esc
at any step changes nothing and prints nothing. Without a terminal,
`/provider` prints the provider's settings instead.

`/config` (alias `/settings`) is one picker over every setting with its
current value (`Provider`, `Model`, `Permissions`, `Theme`, `Memory`);
choosing one opens that command. Without a terminal it prints the same rows
and the config file's path.

## Dialogs

Permission and question dialogs are arrow-key menus:

```
┃ Bash command
┃
┃   cargo test --all
┃   Run the full test suite
┃
┃   Do you want to proceed?
┃ ❯ 1. Yes
┃   2. Yes, and don't ask again for `cargo test` commands
┃   3. No, and tell Meccha what to do differently (esc)
```

- Every dialog hangs from a spine on the left and is open on the right:
  `AMBER` when it asks for permission, `BRAND` for a choice. No closed boxes:
  they break when the window narrows and spoil copied text. The title is on the
  first row (`Store · 1 of 3` for one of several questions), the keys on the
  last.
- In a low window the blank rows go first, then choices away from the pointer
  fold into `↓ 2 more`. What the dialog asks about always keeps a third of the
  rows.
- One layout for every dialog: titled by kind (`Bash
  command`, `Edit file`, `Create file`, `Overwrite file`, `Fetch`, `Web
  search`, `Subagent`, `MCP tool`, `Ready to code?`), the minimum content to
  decide, a bold question, numbered choices. No "requires approval" line: the
  title already says it. Only informative reasons (ask rules, writes outside
  the workspace, hook reasons) appear, in `WARNING`.
- Previews: Bash shows the command verbatim (indentation, blank lines, and
  spacing kept; long lines wrap between words with a two-column hanging
  indent, and a token too long for any row is split rather than leaving a
  short word alone before it), without a leading `cd <cwd> &&`, with paths
  under the working directory shown relative, then its description
  (muted); Edit shows a
  numbered diff with `DIFF_*_BG` bands (when the text to replace is not in
  the file: `⚠ The text to replace is not in app.py · this edit will fail`
  in `WARNING`, then unnumbered `-`/`+` rows); Write shows the new file (or a diff
  when overwriting); plans render light markdown in full. Long previews end
  with `… +N lines (ctrl+o to expand)`; Ctrl+O shows the whole preview in a
  scrollable window (↑↓/PgUp/PgDn scroll, `12–40 of 52` status, Esc or
  Ctrl+O collapses); the footer then reads `↑↓ to scroll · … · esc to
  collapse`, so the mode is visible. The dialog always fits the screen height.
- Focus starts on `Yes`; the pointer `❯` and focused label are `BRAND_BRIGHT`,
  numbers and descriptions `MUTED`.
- ↑/↓ (j/k, Tab) move, Enter confirms, number keys choose directly. Other
  letters (including `y` and `n`) jump to the note on the last row and are
  typed into it, so `no, use make clean` + Enter denies with that note;
  no letter ever approves. Typing already under way when the dialog opens
  (keys less than 0.7s apart) keeps going to the composer draft, editing
  keys included (Backspace, Ctrl+U/W/K/Y/A/E, Alt+B/F/D), so a half-typed
  line is never split between the draft and the dialog.
- Option 2 names the exact session grant, with the rule in `CODE_INLINE`:
  ``for `cargo test` commands`` (stored as `Bash(cargo test:*)`), ``for
  `python3 -m pytest` commands``, ``for `npm run build` commands``. The
  prefix is the program plus a following word that reads like a subcommand
  (not an option, path, or existing file), plus the script a runner
  subcommand names (`run`, `exec`, `x`); `python -m` keeps the module.
  Interpreters, shells, wrappers (`sudo`, `xargs`, `env`), destructive
  programs, and segments led by a shell keyword or builtin (`for … done`,
  `if … fi`, `exit 1`) are only granted `for this exact command`. A prefix also covers
  chains of the granted command with read-only commands (`cd <cwd> &&
  python3 -m pytest -q 2>&1 | tail -40`), but never file redirections or
  variable assignments. Other options: `Yes, allow all edits this session`
  (workspace files), `for requests to docs.rs, also ones that send data`.
- Read-only shell commands never ask, in the main agent and every
  subagent: each segment of a `&&`/`||`/`;`/`|` chain must be a read-only
  program from a table (`ls`, `cat`, `grep`, `rg`, `find` without
  `-exec`/`-delete`, `git status/log/diff/show/branch`, `git config` reads,
  `sed -n`-style printing, `<tool> --version`, …), with no redirection to a
  file (`>/dev/null` and `2>&1` are fine), no command or process
  substitution, subshell, here-doc, or variable assignment. Allow, ask,
  and deny rules apply to each segment too. Plans offer `Yes, and auto-accept edits` / `Yes, and manually
  approve edits` / `No, keep planning`.
- The last row, `No, and tell Meccha what to do differently (esc)`, opens an
  optional note. Enter with no note, Esc, or Ctrl+C rejects the call **and
  stops the turn**: the transcript shows `⎿  Interrupted · What should Meccha
  do instead?` and the composer takes the user's instruction (the model is
  told the call was rejected and to wait). Enter with a note denies the call
  and the turn continues with the note (tool result starts `User denied`).
- Within one reply, neighbouring calls that only read (reads, searches,
  fetches, and Bash commands the read-only table accepts) run together: their
  dialogs one at a time, then the calls, results in the model's order. Any
  other call is a barrier: it goes dialog → run → result alone, after what
  comes before it and before what comes after. So does a call that waits
  (`sleep`, a background start). From the first Agent call of a reply on,
  everything runs side by side.
  Subagents use the same dialog, titled `Bash command · Explore subagent`;
  the first one prints the agent's `● Task(description) · type` row (muted
  bullet) above it, and the finished block replaces that row.
- `/permissions` lists the mode, the session's "don't ask again" grants (as
  rules, e.g. `Bash(cargo test:*)`), and the allow/ask/deny rules from
  settings; choosing one offers to remove it (settings rules are removed
  for the session only). `/permissions remove <rule>` does the same.
- Questions (AskUserQuestion) use the same frame: header as title, `1/3`
  progress on the right, options with muted descriptions, multi-select
  checkboxes (`☐`/`☒`, space toggles), and an `Other` row whose answer is
  typed on the line under it. A key-hint footer sits under the frame; at
  narrow widths the least important hints drop first and `esc dismiss`
  always stays.
- After answering, the dialog is erased. Approvals leave nothing (the tool
  header's bullet turns green with the result); a note leaves
  `  ⎿  Denied · "use pnpm instead"`; questions leave `  ⎿  Auth: OAuth`.
- Resizes: the dialog redraws at the new width; the old frame's rows are
  recomputed for the reflowed width and cleared row by row (never "erase
  below" from the top-left corner, which tmux turns into scrollback).
- SIGTERM/SIGHUP/SIGQUIT restore the terminal (cursor, termios, bracketed
  paste, alt screen) before exiting with 128+signal.
- Without a TTY (or when raw mode is unavailable) dialogs fall back to a plain
  numbered prompt.

## Command-line output

Every subcommand, one-shot run and argument error prints through one kit
(`src/cli_out.rs`, a test keeps direct `println!` out) and follows the same
grammar outside the REPL:

```
  Doctor  Meccha 0.12.0 · linux/x86_64              title, then its fact (MUTED)

  ✓ Provider     anthropic · 127.0.0.1:8731   38ms  glyph, label, detail, time
  ✗ MCP broken   not connected
    spawning MCP command '/nonexistent/bin'         error detail (ERROR)

  Ready                                             the outcome (SUCCESS, bold)
  → mech doctor --full also tests chat and tools    next step, always last (BRAND →)

  ✗ Session 'x' was not found                       top-level error (stderr)
  → See saved sessions with mech sessions list      its next step
```

- One blank line before a block and one after it, none inside a group.
- Meccha calls itself what the user typed (`mech` through the symlink), in
  hints, errors, examples and help. Commands in a hint are in `TEXT`,
  the words around them `MUTED`; no backticks are shown.
- Nothing is right-aligned: counts and times follow the text, muted.
- **A pipe or a file gets the plain lines it always had**, byte for byte:
  the name `meccha`, backticks, and the older column layout. New looks are
  for terminals only (`cli_out::layout_width()` is `None` for a pipe). New
  facts for scripts are added fields in JSON or added lines on stderr.
- Key hints name the variable the configured provider reads its key from
  (`OPENAI_API_KEY` for an OpenAI provider, a configured `api_key_env`, or
  the config file when the key is written there), never another protocol's.
- Quiet success: one `✓` line, optionally one muted follow-up line.
- Follow-up and hint lines sit 4 columns in under a glyph line (2 under a
  plain heading such as `No skills found`) and wrap to the terminal
  between ` · ` segments and words, never inside a `` `command` `` span,
  so the terminal never hard-wraps one mid-word; piped, they stay whole.
  A next step belongs on its own line after `→`, not in the error text
  (`✗ The daemon is not running` / `→ Start it with mech daemon start`).
  Rows have no trailing padding.
- Lists are aligned tables with a muted header row; ids are shortened,
  times are relative (`2h ago`), long text is cut to the content width on
  a terminal and left whole when piped.
- Color only when stdout (or stderr, for errors) is a terminal and neither
  `NO_COLOR` nor `--no-color` is set. `--json` and `-p` outputs never
  contain ANSI, and `-p` writes only the answer to stdout.
- `--help` headers use `BRAND`, flags are bold, placeholders muted; every
  command ends with an Examples block where one helps. `-h` is one screen:
  how to start, the commands in four groups, the common options. `--help`
  has everything, with the `-p` output formats and the exit codes.
- Argument errors read like every other error on a terminal and name the
  likely option, value or command. A near miss of a command name alone on
  the command line (`mech doctr`) asks whether the command or the prompt
  was meant; without a terminal it is noted on stderr and sent as a prompt.

### Run modes

- Interactive when stdin and stdout are terminals and `-p` is absent.
  `meccha "…"` opens the same session (welcome box, fox at rest) and submits
  the prompt as the first turn, echoed exactly like a typed one.
- Print mode otherwise (`-p`, piped stdin, redirected stdout): one run,
  then exit. Piped stdin is the prompt, or follows a prompt argument after
  a blank line; stdin that stays open and silent for 3s is skipped with a
  one-line note on stderr, so no parent process can hang a run.
- stdout carries only the answer (`text`), one result object (`json`), or
  NDJSON events (`stream-json`). Every `assistant` event carries `model`,
  `stop_reason`, and that call's `usage`; `result` is always last.
- On a terminal the same run (`src/oneshot.rs`) shows a status line on
  stderr that says what runs (`● Editing app.py · 6s`), counts a retry down
  in place and erases itself; then the answer with its Markdown rendered;
  then `✓ app.py +4   ·   8s   ·   mech -c to continue`. A background job
  draws nothing, and nothing is drawn in the first 1.2 s.
- Whatever the format, stderr names denied actions with the options that
  allow them (also `permission_denials` in the result), rules and settings
  that are not in effect, and each retry. A file named on the command line
  that cannot be used is an error, not a warning.
- A failing server is retried for 10 minutes (`--max-retry-time`), not
  forever as in a session: nobody is there to press Esc.
- The run ends when its reader does (`| head`), with exit code 141.
- Exit codes: `0` success, `1` failed or stopped at a limit (the result's
  `error_*` subtype says which), `2` bad arguments, `128 + signal` when
  stopped by a signal. Limit messages say how to continue (another prompt,
  or `meccha -c`).
