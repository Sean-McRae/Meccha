# Agents on screen and their scheduling

## Agent panel

```
──────────────────────────────────────────────────────────────────────
❯ Message Meccha while it works
──────────────────────────────────────────────────────────────────────
  ↓ to view agents                                  ⏵⏵ accept edits on

  ● main
  ● ext/uri     Reading php_uri.c                    1m 03s · ↓ 12k tokens
  ● ext/phar    Searching PHAR_GET_32                   54s · ↓ 9.8k tokens
  ◯ coordinate  waiting on 2 agents                  2m 10s · ↓ 4.1k tokens
    ● zip       Running make test                       12s · ↓ 1.2k tokens
  ◯ ext/dom     queued #3
  +42 queued · 17 done
```

- One row per subagent under the composer footer (after a blank row), only
  while the turn has subagents. `● main` (`BRAND`) comes first.
- Row: status glyph, short name, current activity in plain words (`MUTED`),
  and `elapsed · ↓ tokens` right-aligned in `MUTED`. Glyphs: running is the
  `●` in `BRAND`; queued `◯` `SUBTLE` with `queued #N`; waiting (lent its
  slot to its children) `◯` `MUTED` with `waiting on N agents`; finished `✓`
  `SUCCESS` / `✗` `ERROR` for 2.5s, then the row collapses (the finished
  `● Task(…)` block is already in scrollback).
- Names are the words of the description that set an agent apart from its
  siblings (`Audit ext/uri for memory bugs` → `ext/uri`), at most two words
  and 14 columns, numbered when they collide; the agent type when there is
  no description. Children indent two columns under their parent.
- Activity: `Reading file.rs`, `Editing file.rs`, `Searching pattern`,
  `Finding **/*.py`, `Running cargo test` (or the command's description),
  `Fetching host`, `Thinking`, `Waiting for model` (before its first step,
  and 4s after a tool returned with nothing new); ` ✗` is appended when the
  last tool failed. Tokens are the
  scheduler's exact count when reported, else estimated from activity.
- Budget: up to two fifths of the terminal height (at least `main` and one
  more row). When agents do not fit, the most relevant are shown (running,
  waiting, just finished, queued; the selected agent always), in tree order,
  and a muted summary row counts the rest: `+3 running · 42 queued · 17 done`.
- Narrow terminals drop tokens first, then the time; the activity is cut
  with `…`; the name column never exceeds a third of the width.
- Navigation: `↓` on an empty composer moves focus into the panel (the
  footer reads `↑↓ select · enter to view · esc to go back`, the composer
  cursor is hidden, the selected row gets a `BRAND_BRIGHT` `❯` and bold name).
  `↑`/`↓` move (↑ past `main` returns to the composer), Enter or → opens,
  Esc or ← returns to the composer and never interrupts; typing anything
  returns to the composer with that key. `↑` on an empty composer still takes
  back the newest queued message.
- Enter opens the agent's session view (below), live: it opens at the
  latest step and follows the agent while it runs; Esc returns to the turn
  with the live region intact. `main` opens the transcript. The turn keeps
  running underneath; its output is deferred and printed when the viewer
  closes. A permission dialog closes the viewer so it can ask.
- Nested agents report up the tree, so every agent of the turn is in the
  panel (indented under its parent) and can be opened; a nested agent's
  finished `● Task(…)` block is printed in its parent's session, not in the
  main transcript.
- Mouse: while the panel has focus (and only then, so the terminal keeps
  its own wheel scrolling and text selection the rest of the time), SGR mouse
  reporting is on: a click on a row opens it, the wheel moves the selection.
  The click row is mapped through a cursor position report (the cursor rests
  on the region's last row). Reporting is turned off when focus leaves, when
  the viewer opens, when the turn ends, and on every exit path. A click
  without the ↓ first cannot be had beside those two: terminals report
  clicks and the wheel together or not at all, and with reporting on a plain
  drag no longer selects text.
- After the turn, agents still running in the background turn the idle
  footer into `2 agents running · ↓ to view`; ↓ on the empty composer opens
  the `/subagents` browser, which updates live.

## Subagent session view

Opening an agent (panel, `/subagents`, or Enter on a `Task` in the
transcript) shows its session exactly as the main view shows a turn, on the
alternate screen:

```
● Audit ext/uri for memory bugs · Explore · 1m 03s          esc to go back

> Audit ext/uri for memory bugs …                 its task, as the user turn
● Read 3 files (ctrl+o to expand)
● Bash(make test)
  ⎿  step 4 of 20
     Running… (12s)

⠙ Reading… (1m 03s · ↓ 12k tokens · ctrl+c to stop)
↳ queued: also check the zip code

──────────────────────────────────────────────────────────────────────
❯ Message this agent while it works
──────────────────────────────────────────────────────────────────────
  esc to go back · ctrl+c to stop · ↓ to view agents

  ● main
  ● ext/uri     Running make test                    1m 03s · ↓ 12k tokens
```

- One code path: each subagent gets the main view's renderer
  (`render::screen`), fed with its own event stream, whose finished blocks go
  to a buffer instead of scrollback. Grammar, colours, spacing, grouped
  reads, diffs, red failed commands, thinking lines, the status line
  (`waiting for model`, retries, `Queued #N · waiting for a slot` while it
  has no slot, `Waiting on its agents` while it lends it), running tools with
  a Bash command's live tail, and the agent panel are the main view's own.
  A resize lays the session out again at the new width. Agents that ran
  before the view existed (earlier turns, resumed sessions) are laid out from
  their records by the same renderer.
- Header: status glyph (`●`, `✓`, `✗`), the description in bold, then
  muted `type · state · elapsed`; `esc to go back` on the right. The
  description is cut before the facts are dropped.
- Composer: the main composer's frame and editing keys. Enter steers the
  agent: the message waits as `↳ queued: text` and reaches it before its
  next model call (an agent that is queued or lending its slot gets it when
  it next runs), then echoes as `> text`. ↑ on an empty draft takes the
  newest queued message back. Drafts are kept per agent, so switching views
  never loses typing. A message still queued when the agent ends is listed
  as `· Not delivered (the agent had finished): text`.
- Stop: Ctrl+C clears a draft; on an empty one it arms
  (`Press ctrl+c again to stop this agent`, 1.5s) and a second press stops
  the agent, foreground or background. Its turn is dropped: running tools
  are cancelled (Bash process groups are stopped) and its own subagents go
  with it. The session ends with `⎿  Stopped · its parent agent was told`;
  the parent's tool result says the user stopped it and not to restart it
  unless asked; its `● Task(…)` block reads `Stopped` and its panel row `✗
  Stopped`.
- Footer hints, least important dropped first: `esc to go back · ctrl+c to
  stop · ↑ to edit queued · ↓ to view agents`; with a draft `enter to send ·
  ctrl+c to clear`; once ended `esc to go back · ctrl+o to expand` (the
  composer then reads `This agent has finished` / `was stopped`).
- Keys: ↑/↓ on an empty draft scroll the transcript, ↓ at the bottom enters
  the agent panel (`↑↓ select · enter to view · esc to go back`; Enter on
  `main` returns to the main view, on another agent switches to it).
  PgUp/PgDn page (a muted `↓ N more rows below · pgdn to scroll` row marks a
  scrolled view), Home/End jump, ←/→ (Tab/Shift+Tab) on an empty draft move
  to the previous/next agent, Ctrl+O opens the full session document (every
  call untruncated), Esc goes back. The mouse is the terminal's (drag
  selects text): its wheel arrives as ↑/↓ and scrolls, and a wheel turn or
  held ↓ that reaches the bottom stops there instead of entering the panel.
  As in the main view, mouse reporting is on only while the panel has focus
  (a click opens a row, the wheel moves the selection).
- The composer is the main one: a large paste becomes a `[Pasted text #N +M
  lines]` chip (one Backspace removes it; it expands when delivered), a
  dragged-in file becomes an @-mention, Ctrl+Z suspends from any viewer
  screen (the shell gets the main screen back; `fg` returns to the view).

## Transcript viewer and subagents

`Ctrl+O` (and `/transcript`) opens a full-screen viewer on the terminal's
alternate screen. `/subagents` opens the subagent browser; `/subagents <id>`
jumps straight to one. Chrome is one title line and one footer line of key
hints (least important hints drop first on narrow terminals; how to leave
never drops). Content uses the transcript grammar above, capped at the
content width, with a two-column gutter for the `❯` selection pointer.

- List rows: `● status · type · description · N tool uses · 41s`, only the
  bullet carries status color, with a muted `⎿` line under each (first line
  of the report, or the prompt). Nested subagents indent under their parent.
  ↑/↓ or j/k select, Enter/→ opens, 1–9 open directly, Esc/q closes.
  Opening a subagent shows its session view (above).
- Subagent session document (Ctrl+O in the session view): description, one
  muted facts line, the id; then the
  prompt as a user turn, full thinking, prose, every tool call with full
  input and untruncated result, and the final `Report`. ↑/↓/j/k scroll,
  PgUp/PgDn/space/b page, g/G or Home/End jump, ←/→ (Tab/Shift+Tab) move to
  the previous/next subagent, Esc/q back.
- Transcript: opens at the bottom with the last tool call selected. ↑/↓
  move the selection between tool calls that are on screen and otherwise
  scroll a line; j/k always scroll. Long results start collapsed; Enter
  expands/collapses the selected call, `e` expands everything, and Enter on
  a subagent call opens its session (Esc returns).
- `/` searches incrementally (smart case), `n`/`N` cycle, hits are
  highlighted in place. The footer shows `42–80 of 310 · 25%`.
- Without a TTY the same lines print inline. The terminal is restored on
  every exit path, including Ctrl+C and panics, and pending input is
  discarded so nothing leaks into the composer.

## Swarm scheduling

Agents share N model slots (`src/swarm.rs`); the queue is FIFO and agents
returning from lending their slot go first. A subagent lends its slot while
its own children work, and while its tools run without the model (commands,
the network, files). The second kind is not lent at once: on a server with
one cached prompt a switch costs a re-read when the agent returns, so it
first waits about as long as that takes (0.5 to 30 s), which costs at most
about twice the best choice. How much is read again comes from the first reply
after a switch: when most of the prompt was still there, the server keeps
several, and the next switch costs as many tokens as were missing, however
long the prompt; when less than half was, all beyond the start the agents
share. Before the first switch an agent
waits 2 s at most, to find out. A returning agent never takes the slot from one that is
working; it gets it when that one lends or ends. The main agent keeps its
slot during its own tools: a subagent could hold on to it while the person
waits. The UI only reflects it: each
subagent reports `SubagentState` (`Queued { position }`, `Running`,
`Waiting`) and cumulative `SubagentTokens`, which the agent panel renders;
nothing else prints. The throughput probe is the one visible moment: a
`Measure throughput` tool row while it runs and a single result line
(`Parallel agents: 3 (41 tok/s total; 1→18, 2→31, 3→41, 4→40)`). `/swarm`
follows the command-output grammar: `Swarm` heading, `Slots` / `Limit` /
`Throughput` / `Model` rows, one muted hint; `/swarm bench` uses the
`⠙ Measuring model throughput… (k=3 · 12s · esc to cancel)` bottom row.
