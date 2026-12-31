# The transcript and the line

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

● Task(Audit error handling) · Explore           subagent: one block when it ends
  ⎿  Done (8 tool uses · 41s)                     (live progress is in the agent panel)

✓ Thought for 4s (ctrl+o to show thinking)        thinking, collapsed after it ends
```

Thinking streams as a dim, rolling preview in the live region while it
happens, then collapses to one line in scrollback (omitted when it took under
3s, so quick steps stay quiet). Full thinking is in the
transcript viewer (and printed inline with `--verbose`).

Interrupts read `  ⎿  Interrupted · What should Meccha do instead?`
(under an interrupted subagent block it joins that block's own row:
`⎿  Interrupted (2 tool uses · 26s) · What should Meccha do instead?`;
a subagent's `● Task(…)` row that went to scrollback above its dialog is
replaced by that block, never printed twice)
("Interrupted" in `ERROR`, the rest muted), hanging under an unfinished tool
call, or as its own block (after a blank line) after anything else. Edit and
Write headers say `Update(path)`, or `Create(path)` when the file did not
exist. Read results say `Read N lines` (`Read 2,000 of 200,000 lines` when
partial); a new file says `Wrote N lines to path` followed by a short
preview; edits and overwrites say `Updated path with N additions and M
removals` and show the diff. Diffs use a line-number gutter (at least four
columns, so the sign column never shifts), a `+`/`-` sign, and `DIFF_ADD_BG`/
`DIFF_DEL_BG` bands spanning the whole row (number to content width) with
word-level emphasis (`DIFF_*_WORD`) on paired lines. On 256-color or 16-color
terminals, drop backgrounds and color only the sign and text.

- The bullet of a tool call is muted while running, green on success, red on
  error. Assistant prose bullets are `BRAND`.
- Tool headers use the friendly verb where one exists (`Update` for
  Edit/MultiEdit and overwrites, `Create`, `Read`, `Search(pattern in path)`
  for Grep, `Find(**/*.py)` for Glob, `Fetch`, `Web Search`, `Task` for Agent)
  followed by the target in parentheses. Subagent rows use the same labels.
- A header is one row, never wrapped: a target that does not fit is cut
  with `…` (paths keep their file name), or replaced by the call's own
  `description` argument when it has one. Bash headers drop a leading
  `cd <dir> &&` when `<dir>` is the working directory.
- A header shown above a permission dialog stays in place when the dialog
  leaves nothing under it, and its bullet turns green/red with the result.
  If anything else must print first, the header is taken back and the call
  prints as one block when it finishes: a header is never printed twice.
- Adjacent successful Read/search calls merge into one block:
  `● Read 3 files, searched 1 pattern` / `⎿  a.py, b.py, … (ctrl+o to expand)`.
  The detail row lists the files read (patterns are only counted; a run of
  searches alone lists its patterns), as many as fit the width.
- Bash results show the tail of long or failing output (the verdict lives
  there) under `… +N lines (ctrl+o to expand)`. A failed command gets a red
  bullet and `Error: Exit code N` first, in `ERROR`, with its stderr lines in
  `ERROR` too; stderr of a command that succeeded is muted, and a non-zero
  exit that is not a failure (grep finding nothing) reads `Exit code 1`
  muted.
- Results show at most a few lines and end with
  `… +N lines (ctrl+o to expand)` when collapsed.
- Errors render in `ERROR` under `⎿` with the first meaningful line.
- A blank line separates top-level blocks; nothing inside a block.
- Subagents print one finished block each, in completion order:
  `● Task(description) · type`, `⎿  Done (N tool uses · 41s)` (or `Failed` /
  `Interrupted` in `ERROR`), the report's first sentence of substance muted
  (headings and filler like "I have everything I need." are skipped), and the
  collapse hint. Auto-review (when enabled) runs once per turn, at the end of one
  that changed two or more files and has no open todos (the reviewer is
  given the user's request and asked for a verdict, not for defects: asked
  to find some, it kept searching correct changes for minutes), as an ordinary
  `● Task(Review changes) · code-reviewer` block. That is what one-shot runs,
  missions and daemon agents see. With a person at the prompt the review
  starts when the turn is over (`agent/side_review.rs`): the prompt is back,
  any call that needs approval is refused instead of asked, and its end is
  one line above the composer (`✓ Reviewed 3 changed files · nothing
  blocking`, or `⚠ Review of 3 changed files found problems → your next
  message hands them over`). The next prompt, or any command that needs the
  model, stops it at once; its files, requests and commands join the next
  review. Findings wait as a notice for the next message and start nothing.
  When the model gets findings, a
  muted system note `· Auto-review findings` follows (live and on resume),
  never a `>` prompt; Stop hook feedback reads the same way. Their
  live progress never reaches scrollback, so parallel agents cannot
  interleave.
- Prose markdown: headings bold (H1 underlined), lists hang-indent under
  their marker (`•`, `◦`, `▪`; numbers kept; `☐`/`☒` for task lists), quotes
  get a `SUBTLE` `▎` bar in muted italic, links read `text (url)`, inline
  code is `CODE_INLINE` (in monochrome it keeps its backticks). Fenced code
  is indented two columns with a light keyword/string/number/comment tint
  (`diff` fences tint `+`/`-` lines `SUCCESS`/`ERROR`) and no border; long
  lines wrap, never clip, with continuation rows hanging two columns past the
  line's own indent. Tables have a bold header, a `─┼─` rule, `│` between
  columns, and wrap cells between words to fit, shrinking whichever column
  costs the fewest extra rows (a long header label wraps before a column of
  prose); when columns would shrink under ~8 columns the table becomes one
  `Header: value` record per row.
- Streaming prose never shows markdown it will take back: the unfinished line
  renders with its open bold/italic/code spans closed, a link shows its label
  until the target is complete, and a line that is only a marker so far
  (`-`, `1.`, `##`, `- [ ]`), a fence or a partial table row waits for the
  rest of the line.
- Turn end prints nothing for short turns; turns of 30s or more end with a
  muted `✓ Worked for 54s` (times keep two units: `4m 12s`, `2h 05m`,
  `3d 4h`). Turn errors lead with the cause and wrap
  (`● Can't reach 127.0.0.1:9 (connection refused)`, `● Authentication
  failed: <provider message>`, or `● No API key configured` when no key was
  sent) in `ERROR`, with one actionable `⎿` hint; commands in the hint read
  in primary text, without backticks. Notices are `  · message` (muted) or
  `  ⚠ message` for warnings, wrapped with a hanging indent (never cut,
  their last words are often what to do next); a message sent mid-turn waits as
  `↳ queued: text` until the current step (response or tool) finishes, then
  echoes as `> text` when it reaches the model. Nothing is cut short.

## Live region

Everything that is still happening lives in a live region at the bottom of
the screen, redrawn in place, never in scrollback: running tools, a rolling
thinking preview, the working row, the composer, and the agent panel.
When something finishes it is printed once, permanently, into scrollback.

One owner draws it: `src/bottom.rs`, on a `Stage` from `crates/stage` (which
knows nothing of Meccha and builds in seconds). The renderer sets the rows
above the composer, `src/composer.rs` its own, the agent panel those below.

- **Cells, not lines.** The stage knows what is on screen cell by cell and
  sends the runs that differ, in one synchronized write per frame. An
  unchanged frame sends nothing.
- **One clock.** A row that moves is a function of the time that also says
  when it changes next (`Line::moving`). The clock sleeps until then, and for
  good when nothing moves: an idle Meccha writes 0 bytes once the fox sleeps.
  Late frames are skipped; when writes block, frames come 4 times a second.
- **Height.** While a turn runs the region never gets shorter, so the prompt
  stays on its row; the room is given back when the turn ends.
- **Resize.** Nothing is drawn for 80 ms after the last change of size, then
  the visible rows are drawn anew. Scrollback is never erased.
- **Widths** are counted over grapheme clusters in one function
  (`meccha_stage::width`), and program output is cleaned by one function
  (`meccha_stage::clean`): escape sequences go, a carriage return overwrites,
  tabs become columns.
- **`TERM=dumb`** (or no terminal at all) has no region: a `> ` prompt that
  reads lines, and everything printed once.
- Dialogs have a stage of their own while they own the screen.
- **Leaving** (exit, a signal, a panic of the main thread) erases the region and
  is final: nothing is drawn after it.

## The line and the working row

```
  Reading app.py                     2 of 5 done · ↓ 1.4k tokens · 12s · esc to stop
────────────────────────╼━━━━━━━━╾───────────────────────────────────────── plan ─────
❯ Message Meccha while it works
──────────────────────────────────────────────────────────────────────────────────────
```

The line above the prompt is the one living thing on the screen
(`src/line.rs`):

| State | The line |
| --- | --- |
| at rest | a plain `SUBTLE` rule with the permission mode written into its right part |
| working | a `BRAND` glow travels along it, 1.6 s a pass, 11 frames a second |
| progress is known (an open plan, a download) | it is filled that far, the glow travels over the rest |
| an answer is needed | all of it `AMBER`, and still |
| waiting to retry | `WARNING`, running out with the countdown, once a second |
| a turn ended | it widens to `SUCCESS` (or turns `ERROR`) once and fades, 640 ms; nothing after an interrupt |
| a message was sent, or reached the model | a glint runs right, or back left, once in 240 ms |
| Enter on an unknown command | `no such command` in the label for 600 ms |
| the microphone is open | see [Voice](composer.md#voice-srcdictate-srcinteractivevoice_uirs) |

Any key ends a motion that plays once. With `subtle` motion the whole line
breathes between tones instead; with `off` a short stroke at its start stands
still. With 16 colors or `NO_COLOR` a `━━━` stroke steps along 4 times a
second.

The row above it says what is happening in `TEXT`: the `activeForm` of the
todo in progress, or `Thinking`, `Writing`, `Reading app.py`, a command's own
description, `Running 2 tools`, `Working with 3 agents`, `Compacting the
conversation`. At the right, `MUTED`: `waiting for the model` when nothing has
arrived for 4 s and nothing runs, `2 of 5 done`, the tokens (subagents
included), the time and the key that stops it. Short of room the facts go
first, the last one before the others, then the label is cut, and the time
always stays. When automatic compaction is done one muted row goes to
scrollback: `✓ Conversation compacted · 16 earlier messages summarized
(ctrl+o for history)`. Commands that take a while (`/compact`, `!`, prompt
polish, a download) use the same row and line, with the prompt live under
them.

While a model request waits to be retried after a transient failure, the
label is the reason and a countdown, and the attempt joins the facts:

```
  Connection lost · retrying in 30s                 attempt 7 · 4m 12s · esc to stop
```

Reasons are short, calm and honest: `Connection lost` (a connection that
was made broke), `Can't reach 127.0.0.1:9 (connection refused)` or `Can't
reach host (DNS lookup failed)` (no connection could be made), `Request
timed out`, `Rate limited`, `Server overloaded`, `Server error 502`.

One rule decides how long to keep trying, the same in every mode: a
provider that has answered at least once in this process (any HTTP status
counts) is in an outage, and requests are retried for as long as the retry
policy allows (unlimited by default), so a run of hours or days survives a
server restart. A provider that has never answered and still cannot be
connected to is most likely down or misconfigured: it gets a grace period
(5 minutes, `MECCHA_CONNECT_GRACE` seconds overrides it) to come up, then
the turn fails with the cause first: `✗ Can't reach 127.0.0.1:9 (connection
refused) · gave up after 5m without ever reaching it` and a hint.
At zero it reads `retrying now`; the next token, tool call, or result clears
it. If text had already streamed when the connection dropped, one warning row
goes to scrollback under the partial text, so it is not mistaken for the
answer: `⚠ Connection lost mid-reply · the partial reply above was discarded
and will be regenerated`. A one-shot run shows the same in its status line, or,
when stderr is not a terminal, prints each retry as a
`· Connection lost · retrying in 4s (attempt 3)` line there. Short of room the
reason is cut, never the countdown.

A reply is over at its last event (`message_stop`, `[DONE]`), not when the
server closes the connection: a server that keeps it open delays nothing.
What is left of the body is read in the background for at most 5 s, so the
connection can be used again. A line that breaks after the stop reason costs
nothing either: the reply is whole.

**A silent server** (`provider/silence.rs`). A server of one's own may think
for many minutes without a word, and its silence looks like a dead line. So
silence alone is dead only after 30 minutes (`MECCHA_STALL_TIMEOUT` seconds).
What a server shows makes that shorter, never its name:

- Signs of life (pings, empty comments) count when one interrupted a silence
  and the silence went on after it. A ping that comes together with other
  events, as the first one of a reply does, proves nothing. From then on, no
  byte for four times the longest silence the server ever came back from, at
  least 2 minutes, is a dead line.
- Where they were seen matters. Signs only before the reply begins say nothing
  about its middle. Signs after it has begun and before its first word mean
  that this server begins at once, so they hold for the wait before it too.
- A wrong guess doubles the time for the same request, and a silence it came
  back from is known from then on. The ledger keeps the signs for a day.
- The connection is asked too (TCP keep-alive: first after 60 s, then every
  30 s, gone after four without an answer). The other machine's system answers
  while its server is silent, so that finds a vanished line behind any server,
  unless a proxy stands between. MCP servers over HTTP and services that make
  pictures or sound get the same connection (`reach::lasting`). A request that never got through is given up
  on by the system itself, after about 15 minutes on Linux.

**What had arrived of a broken reply** is not asked for again in the agent's
own turns. Whole calls run. A text or call of more than 400 bytes is
kept as at the output limit (stop reason `connection_lost`): the text goes on
where it stops, the call is not run and its whole lines are in `cut-off/`.
Anything shorter is thrown away and asked for again, as is every broken reply
of a side call.

The composer never disappears, and it is the same one: idle, during a turn and
while a command or the prompt polish runs, with the same keys, history, menus
and voice.

A running Bash command streams its last five lines, dim, under its header
(`⎿  step 4 of 20` … `Running… (3s)`); when it is interrupted those lines
stay in scrollback above the interrupt line, and the model is told what the
command had printed.

Enter sends the draft to the running turn: it reaches the model at its next
step and echoes as `> text`. What waits stands above the working row, numbered,
with when it is due:

```
  1  check the tests too    at the next step
  2  /cost                  after the turn
```

↑ on an empty prompt takes the newest back for editing. A message that arrives
after the model's last step runs as the next turn. Ctrl+C clears a draft, or
stops the turn when it is empty; Esc stops the turn. Nothing typed is lost:
the draft stays, and messages that were waiting stay separate, `with your next
message`; Enter on an empty prompt sends the first one now. Shift+Tab cycles
the permission mode of the running agent; the next permission check uses it.
Ctrl+O opens the transcript immediately, live (as the agent panel's `main` row
does); the turn keeps running and nothing opens by itself later.

Live region layout, top to bottom: the partial line of prose being streamed,
running tools (`● Bash(cargo test)` with a still `BRAND` bullet and
`⎿  Running… (12s)` after 2s), the thinking preview (`⎿` + last two dim italic
lines), what needs you, waiting messages, the working row, the composer, and
the agent panel.
