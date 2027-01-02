# Execution tools

The tools that run things for the agent: interactive terminals, event
streams, code mode, persistent interpreters, isolated worktrees, the
desktop, and the OS sandbox under all of them. Each is an ordinary tool
call with the same hooks and permission checks as the rest; none adds
prompt bytes or requests until it is used.

## Deferred tools and profiles (`src/tools/registry.rs`)

- Every tool schema costs context on every request, and a long tool list
  makes models choose worse. The core set stays as it was; the new tools
  are *deferred*: ToolSearch's description ends with a catalog,
  `Deferred tools (not in your tool list until loaded; load with select:Name,
  then call them):` and one `- Name — summary` line each, and
  `ToolSearch(select:Terminal)` adds the schema for the rest of the session.
  The catalog is fixed per profile, so loading a tool never changes the
  cached prompt prefix before the tool list.
- A native tool registers in one place: an `ExtTool` entry in
  `EXT_TOOLS` (schema, handler, permission access, catalog line, whether it
  may run in a parallel batch). Dispatch, validation,
  the permission engine (`Access::ReadOnly`, `Access::Like(tool, input)`,
  `Access::Ask`), ToolSearch and the tool list read it from there. A call
  checked as another (`Access::Like`) is also shown as that call in the
  approval dialog (`Terminal · Bash command` with the command), and its
  "don't ask again" grants exactly what the other call's would (for
  `python3 -q -i`, that exact command). Any other
  tool, built-in or MCP, leaves the prompt with `register_deferred(&def)`;
  `search(catalog, query, n)` is ToolSearch's ranking.
- `ToolProfile { defaultSet, load, deferred, scriptMode }` is one model's
  tool profile. `defaultSet` (also `tier`) names one of the session tiers
  ("Tiers" under "Model adaptivity": `full`, `standard`, `compact`, `lean`,
  `minimal`; `auto` or unset lets the window choose, `all` is `full`,
  `small` is `minimal`). What is deferred is decided in one place,
  `Profile::deferred(def, tier, mcp_count)`: `load` and code mode keep a
  tool, `deferred` (and `register_deferred`) defers it, and otherwise the
  session's tier decides; `offered_defs(all, profile, tier, loaded,
  sandboxed, can_search)` builds every request's list from it, shaped by
  the tier, with the catalog in ToolSearch's description. `scriptMode:
  true` puts Script up front (code mode), `false` hides it.
  `resolve_profile` layers, lowest first: registered deferrals, a model
  table's profiles (`register_model_profile`), the `tools` section of the
  model's resolved profile (`assets/models.json`, user profile files), the
  user's `"tools"` settings, then the user's `"tools": {"models":
  {"<pattern>": {…}}}` entries (`*` wildcards, case-insensitive). A `load`
  always beats a `deferred`; ToolSearch, Read and Bash are never deferred.
- Computer is offered, behind ToolSearch, wherever there is a desktop
  (`registry::desktop_here`: Windows and macOS outside an SSH session, a
  Linux session with `DISPLAY` or `WAYLAND_DISPLAY`, WSL with Windows
  around it). Elsewhere it is not listed, and a call says what to use
  instead; `"tools": {"enable": ["Computer"]}` offers it all the same.
  Whether it may act is the permission engine's to say, not the list's. A
  helper that only looks may look at the desktop, not act on it.

## Terminal (`src/tools/terminal.rs`)

- PTY sessions (portable-pty; Unix PTYs and Windows ConPTY) with a `vt100`
  screen per session. Actions: `start` (a command line, or a login shell),
  `write` (text and named keys: enter, tab, esc, arrows honouring the
  program's cursor-key mode, ctrl+x, alt+x, f1–f12…), `paste` (bracketed
  when the program asked for it), `read` (screen, or `mode=log`: output
  since the last log read, escapes stripped, progress lines collapsed to
  their last state), `handover`, `take`, `kill`, `list`.
- Every call waits for output to settle (`settle_ms`, default 300) or for
  `wait_for` (a regex over the screen and new output), up to `wait_seconds`
  (default 10), and returns `[term_1 · running · 40x120 · cursor
  3:5 · wait_for matched />>> ?$/]` then the screen. After the first look
  only the changed rows are shown (`  7│text`) when that is shorter.
- The reader thread answers cursor-position and device-attribute queries,
  so programs that wait for them (readline, prompt toolkits) start.
- Permissions: `start` is checked as `Bash(command)`. Typing into a shell
  (bash, zsh, fish, sh, pwsh, cmd…) is free until Enter; the line Enter
  submits (what was typed since the last Enter) is checked as a Bash
  command. Text or Enter sent to any other program needs the terminal's
  approval as itself; navigation and control keys alone are free.
- Any number of sessions. One stays open as long as its agent is there;
  those of a helper that is done end after 30 minutes without use.
  TaskStop takes a terminal id.

### Handover

`Terminal(action=handover)` gives the user's keyboard to the program, for
passwords, 2FA codes and choices that are the user's. The TUI switches to
the alternate screen, resizes the PTY to the terminal (one row less), draws
the program's screen and keeps it current with `vt100` diffs; the bottom row
is a reverse-video bar: ` Meccha handed you the terminal · <command> ·
Ctrl+] hands it back `. Keys go to the program as the terminal would send
them (pastes bracketed when asked for). Ctrl+] or the program exiting ends
it; the alternate screen closes, the PTY size is restored, and the agent
gets `The user handed the terminal back. Their keystrokes were not recorded;
the program's screen now:` and the screen. Keystrokes are never logged or sent to the
model. Without a person at a terminal (headless, daemon, piped) the call
fails with: use AskUserQuestion for decisions, or tell the user which
command to run; never ask for secrets in chat.

## Monitor (`src/tools/monitor.rs`)

- One source per monitor: `command` (stdout and stderr lines, in its own
  process group), `file` (a tail from the current end, surviving
  truncation), `watch` (a path or glob; `created`, `modified`, `removed`
  lines), `socket` (`tcp://host:port`, `unix:/path`; link-local and cloud
  metadata addresses refused) or `task_id` (a background Bash task's new
  output, ending with the task).
- Lines pass `filter` (regex), are gathered until a burst is over (20 ms
  without a new one, 500 ms at most; or for `coalesce_ms`) and delivered as `<monitor-event id="mon_1" source="…" lines="2">` before
  the agent's next model call, the way `<agent-report>` messages are. The
  last one carries `ended="until matched"` (or the timeout, `max_events`,
  the source closing). What a source says before the agent has read the last
  of it joins that event, and `seen="2.4s ago"` tells how old the newest line
  is where it waited.
- `cut_in`: the agent wants to know at once. Such an event ends a thought
  that was begun without it (never a text or a call that is being written),
  and the wait for a running command; the next reply is thought to its end.
- `until` ends the watch at its first match, and keeps the agent's turn
  open until then (or `timeout_ms`, default 5 min, max 30): "start the dev
  server and tell me when it listens" takes one tool call and no polling.
  A command source is checked as Bash; the others only read.

## Script — code mode (`src/tools/script.rs`)

- A JavaScript program (QuickJS via rquickjs, its own thread, 256 MB, a
  deadline, interrupted with the turn) that calls tools: `read`,
  `readText`, `write`, `edit`, `glob`, `grep`, `bash`, `webFetch`,
  `webSearch`, `agent`, and `call(name, input)` for any other. Each is
  synchronous (`await` works too, top-level included), returns the tool's
  text and throws on a tool error. The value of the last expression is the
  result (objects as JSON); `console.log` prints. Output is capped at 20,000
  characters and ends with `[4 tool calls: Glob, Read ×3]`.
- Every inner call goes through `registry::guarded_call`: PreToolUse hooks,
  the permission engine, an approval dialog when someone can answer, then
  PostToolUse hooks. Script, plan-mode switches and Handoff cannot be called
  from a script. The engine itself has no file, network or process access.
- Deferred by default; on up front only where a model profile sets
  `scriptMode: true`.

## Repl (`src/tools/repl.rs`)

- Persistent Python (the workspace `.venv` or `venv`, then `$VIRTUAL_ENV`,
  `python3`, `python`) and Node sessions, named (`session`, default
  `default`), at most six per agent. A small embedded driver reads JSON
  requests on stdin and answers behind a per-session random token on
  stdout, so stray output from C extensions cannot break the protocol.
- Python shows a final expression's repr (`Out: …`) like a notebook, runs
  top-level `await`, trims tracebacks to the user's cells (`<cell 3>`), and
  returns matplotlib figures as an image (Agg backend). Node shares one
  global scope across calls and awaits promises.
- `timeout_ms` (default 120 s) sends SIGINT: the code stops with
  `KeyboardInterrupt` and the session keeps its state; one that does not
  stop is killed and the result says the state is lost. `sys.exit()` ends
  the session. Each exec is checked as `python3 -c '<code>'` / `node -e
  '<code>'`; sessions run under the sandbox like Bash.

## Read for documents and images (`src/tools/readers.rs`)

- PDFs come back as text page by page (`--- page 3 of 12 ---`), `pages="1-5"`
  / `"2,7-9"`, cut at the output budget with the range to continue from.
  `pdftotext` is used when installed; otherwise the page tree is followed in
  process (`research::pdf::page_texts`, object streams included). A single
  selected page without a text layer comes back as an image.
- `look: true` shows the pages of a PDF, a document, slides or a sheet as
  they look (`src/tools/pages.rs`): one large, several on one sheet with
  their numbers; `region` draws a part of a page larger. Word, PowerPoint,
  Excel or LibreOffice draw their files where they are installed
  (`src/tools/office.rs`; from WSL those of Windows). Without them
  `crates/office` turns the file into a page (`docs`, `slides`, `sheets`),
  which a browser of Meccha's own lays out (`layout.js`: line breaks, page
  breaks, columns, what stands beside text) and draws; the result says that
  it is close, which fonts are missing and what is not shown (SmartArt).
- A PDF page is drawn by `pdftoppm` where it is installed, otherwise by the
  browser's own viewer, asked through `viewer.js`. The viewer paints only in
  the tab in front, so one file at a time is drawn in one tab that turns the
  pages. A picture counts once two in a row are the same, differ from the
  page before and are not one plain color.
- Notebooks come back as cells with their outputs: `[cell 2 · code · In
  [3]]`, the source, `[stdout]`, `[result]`, `[error] Name: value` with a
  trimmed traceback; image outputs are named, and attached when one cell is
  read (`cells="4"`). `offset`/`limit` show the raw JSON for editing.
- docx (headings as `#`, tables as `| a | b |`, footnotes), pptx (`--- slide
  N ---` in slide order, speaker notes, `pages=` picks slides), xlsx
  (`## Sheet 1: Name (rows, columns)`, rows as `  12 | a | b`, formulas as
  `3 (=SUM(A1:A2))`, `sheet=` by name or number) and odt/ods/odp, through
  an in-house ZIP reader (stored and deflate, size-capped) and XML scanner.
- Images larger than 2048 px or 3.75 MB are downscaled to fit instead of
  refused; `region={x,y,width,height}` crops and `zoom` scales, and the
  result says how shown pixels map to the original.

## Rehearsing (`src/tools/rehearse.rs`)

`Rehearse(command)` runs a command on a copy of the work folder (of the whole
repository, when it is in one) and reports what was deleted, changed and
created there, and what changed in git. The system's own copy is used, which
shares blocks where the disk can; git's objects are lent through `alternates`,
and worktree links are turned to the copy or dropped, so nothing git does in it
reaches the real repository. Paths to the real folder in the command are turned
to the copy. Copying has 30 seconds unless `copy_seconds` says more; then the
tool says how large the folder is and runs nothing.

It is decided by the permission engine as the same command in Bash. A command
that says it acts elsewhere (`external_effect`, programs that act on the
machine or through a server, a place outside the folder) is not run. The
sandbox, where there is one, allows writing in the copy only and closes the
network, whatever the session's own sandbox is. Where there is none (Windows)
the real folder is watched like during any command: what reached it is named
and can be undone. Every result says what was not rehearsed.

## Worktree isolation and BestOf (`src/tools/worktree.rs`)

- `Agent(isolation="worktree")` snapshots the workspace (uncommitted and
  untracked files included, through a temporary index; the user's index,
  branches and stash are untouched), checks it out at
  `<repo>/.meccha/worktrees/wt-<id>` on `meccha/agent/wt-<id>`, and runs the
  subagent there from the same subdirectory. Its report ends with
  `[worktree wt-…: 2 file(s), 14 line(s) changed, not yet in the workspace]`,
  the diff stat and the next steps; one that changed nothing is removed.
- `Worktree`: `list`, `diff` (or `stat`), `merge` (applies the changes as a
  patch on the workspace as it is now, three-way when it moved on, conflicts
  named; `check` must pass in the worktree first; the worktree and branch
  are removed unless `keep`), `discard`. list/diff only read; merge and
  discard need approval.
- `BestOf(prompt, check, n=2..4, select=smallest_diff|first_pass)`: n
  attempts from one snapshot run as parallel subagents, each told it is one
  of n and judged by `check` (run through the Bash checks in its worktree).
  The winner is merged (unless `apply=false`) and the rest discarded; when
  none passes, every worktree is kept and each attempt's check output is
  shown.

## Computer (`src/tools/computer.rs`, `crates/desk`)

- Desktop control, wherever there is a desktop. `state` and `find` read windows and controls as
  short lines with an `[index]`; `click`, `double`, `right`, `hover`,
  `drag`, `scroll`, `type`, `set`, `key`, `hold`, `open`, `window`,
  `clipboard` act by index, by words or by a point of a picture: the
  last one the model had seen when it wrote the reply, however many calls
  the reply holds and whatever pictures they bring, or the one a step names
  (`"picture": 5`). The agent tells it at each request (`has_read`);
  `wait` and `batch` join them. `screenshot` shows the screen, a window or
  a region in full detail. Pictures are at most 1568 px long; points are
  scaled back and follow a window that has moved.
- Several alike are told apart by what they stand with (`hands/same.rs`): a
  line keeps the words of its row and the control that says the first of
  them, not only its own identity, since some programs hand their controls on
  from row to row. An index means the control the model saw when it wrote the
  call. Right before a press or a letter both are asked for once more; if the
  row has moved it is found again, if it is gone nothing is done. A place in a
  picture is not judged by the list as it was read, which may be older than a
  row that came since: the system is asked what lies at that one point
  (`Desk::under`), right before the press and right after, and the words of
  that row have to look as they did in the picture. Where the reading was slow
  and does not have the row yet, its strip of the window decides the same way:
  as in the picture, and there only once. Between that last look
  and the act nothing can be stopped: `tests/moving.rs` prints how long it is,
  and the answer says so when the window moved in just that time.
- One eye watches the whole desktop from the first use until the last session
  ends, the person stops it, or five minutes pass without use
  (`hands/eye.rs`), on a thread and a connection of its own. Where the system
  tells what is drawn (`Desk::stirred`: the dirty rectangles of the desktop
  duplication on Windows, DAMAGE on X11) only that is compared, at once; else
  whole pictures a few times a second. Covered windows are looked at one by
  one, every second while things change in them and at least every ten, and an
  answer says how long ago. It keeps pictures of what changed for three
  minutes and at most 48 MB, in memory only. An answer tells a session once
  what it has not been told: windows, notices, changes elsewhere; what goes on
  by itself (a clock, a film) is said when it begins and when it stops. The
  windows in which the person keeps secrets are named, and never read or cut
  out. On Wayland nobody watches between the calls, on macOS notices come
  without their words: the answer says both. Whoever leads a live session gets
  `{"type":"watching","source":"computer","on":true}`. `tests/eye.rs` prints
  how soon a notice is known, which flashes are seen and what it costs.
- A window is read from what is in view on (`crates/desk/src/sweep.rs`, the
  same for every system): level by level, in a long list by halving until the
  part in view is found, for 220 ms at most. The rest is known by its number
  (`Tree::rest`) and read on in slices of 25 ms between the calls
  (`Desk::more`), a third of the time at most, so that the program keeps its
  own; `find` and a name that fits only in part wait for it, up to 6 s. What is
  out of view is told from memory and asked again right before it is used.
  UI Automation cannot be told to stop, and takes a millisecond and more for
  every control when all of a long list is asked for at once. So on Windows
  (`win/reads.rs`) the places of small windows come from Windows itself, and a
  long list without them is gone through one by one from a control that lies in
  view. A small window whose program is too busy to answer is told as Windows
  knows it: its kind, its label and its place. `tests/many.rs` counts what
  the window itself knows to be in view against what a look at 3,000 controls,
  and at a list that grows without end, told of it: what is missing without a
  word is a fault, however quick the look was. Nothing is put to a program that
  holds it up for more than 250 ms in a window of a thousand rows, as no time
  limit of ours ends that: `tests/hold.rs` puts each question alone, and the
  numbers stand in `win/reads.rs`.
- `crates/desk`: the trait `Desk` has few plain primitives, one backend per
  system; everything clever is in `hands.rs` and the same everywhere: a
  control is found again when it moved, does its work through its own
  pattern where it has one and by mouse otherwise, and each act ends with
  what changed. One thread per desktop (`worker.rs`).
- Backends: Windows by Win32 and UI Automation; WSL through one lasting
  helper (`meccha.exe --desk-helper wsl`, else one PowerShell with
  `helper.ps1`), newline-separated JSON both ways; macOS by CoreGraphics
  and the Accessibility API (a picture there comes from a service of the
  system that can hang for thirty seconds: after two the hands go on with
  `screencapture`, and the answer says so, `patience.rs`, `Desk::trouble`; to
  read a submenu makes its program fill it, which can hang the program: it is
  listed as closed and read when it is wanted, `Desk::unfold`); X11 by its protocol; Wayland by `grim`,
  `ydotool`, `wtype`; on both of these the controls come over AT-SPI.
  Browsers there name their controls only when they are told at their start:
  `open` tells them. On Wayland only controls work beside the person (read,
  press, fill in); points, keys and scrolling need the shared mouse, and
  there are no covered windows, no own pointer and no places of windows.
  No test proves that system yet, and `state` says so.
- A screen of its own (`crates/desk/src/own.rs`, `src/tools/screens.rs`): the
  action `screen` opens a desktop nobody sees, and from then on every call of
  that session goes to `Backend::Own` with a worker of its own. `Desk::sole`
  says that nobody else is there, so nobody is waited for or asked. On Linux
  it is Xvfb with a key, a bus and a small window manager of its own
  (`x11/manager.rs`); programs carry a mark in their environment, by which
  they are ended. On Windows it is a second desktop in the person's window
  station: windows hear only from their own desktop, so a second Meccha
  (`--desk-helper own`) runs on it, all in one job that ends with Meccha, and
  puts the pictures of the windows together (`win/alone.rs`). A window station
  of its own would have its own clipboard, but programs draw nothing there,
  and the limits a job can set on the clipboard break browsers; so what a
  program copies there is taken into the agent's clipboard within a few
  milliseconds and the person's is put back. Nothing falls back to the
  person's screen: what cannot open there is refused with the reason, and
  after a screen is gone the calls of that reply are refused too.
  `tests/own.rs` has two agents work at once beside a person.
- Looking only reads. Acting asks, per program: `placed` names the programs
  a call acts in, a grant is `Computer(Notepad)`, and at each step the
  program really acted in is checked again. Text for a terminal is judged as
  a command too.
- What a press does is told from the control, by the judge the browser's
  pages have (`permissions/acts.rs`). When a call is asked about, every step
  of it is looked up: the name of the control at the index, the words or the
  point, for Enter the buttons that follow the field, for a shortcut the
  control that goes by it (`hands/press.rs`). `computer::placed` writes it on
  the call as `@desk` (whatever a caller wrote there is dropped). Right
  before the press it is looked at again (`Watch::press`): under another
  name, to somebody else, or with an effect nobody was asked about, nothing
  is pressed. Where the program names nothing, the question says so, and
  `does` in the call says what the press does. An order of `play` ends when a
  control comes up where it clicks.
- For pages and programs alike, a yes to working there is none to sending
  there (`permissions/acts/sending.rs`). Sending is asked for by itself, with
  what goes out, to whom and where, once for every place; somebody else to
  send to is another place. Who gets it is read from the field for it, from
  the field written in ("Message Anna"), else only the title is known, and
  the question says so. The lasting yes is `SessionGrant::Sending`, the
  person's rule `Computer(send:Mail)` or `Browser(send:example.com)`. A form
  that only searches or filters sends nothing. Buying, deleting for good and
  giving access are asked each time, also where the program is allowed.
- What shall happen while nobody is there the person allows beforehand
  (`Rule::gives`): `send:PLACE` or `send:*`, `delete:PLACE` and
  `share:PLACE` for one named place, nothing for paying. Such rules count
  from their own settings and the command line only; a folder's are left out
  (`context::restrict_project_settings`), and a hook's "allow" does not stand
  for them. A mission does what they allow instead of holding it. A refusal
  names the rule that is missing, to the agent and at the end of the run.
- Password fields, password managers, the system's security questions,
  Meccha's own windows and its terminal are never acted on.
- Meccha works beside the person. An act is done the first way that shows an
  effect: by the control itself; by input handed to that window alone, also
  where it is covered (posted messages on Windows, events for one process on
  macOS); last, and only with the person's yes, by their own
  mouse and keyboard in a pause of theirs, after which pointer, focus and
  order of the windows are put back. A window they are working in is left
  alone until they leave it. Its own pointer is a small window that is in no
  picture: a teal arrow with a white rim, and a small fox beside it that goes
  after a second without movement, so that it covers no text; `/config` has `Autonomy`, `Own cursor` and `Shared mouse`. Ctrl+Alt+Shift+Esc
  stops it from anywhere. Held keys are always let go.
- Killed in the middle of something, Meccha leaves nothing held down: a small
  process that outlives it knows what is owed, told before each act, and pays
  it (`keeper.rs`; on X11 `x11/keeper.rs`).
- On X11 Meccha has no pointer and keyboard of its own (`Desk::beside`), and
  shows none: what the controls do themselves works beside the person, for
  the rest they are asked for theirs. The server can give a second pair, and
  `x11/beside.rs` knows how to use it, but Chromium before the end of 2026
  (Chrome, Electron) heeds only the keyboard made last, so the person could
  no longer write there; and once it is taken away, GTK ends its programs.
  The question to the person says so (`computer::why_the_mouse`).
  Beside the person there, as measured: read, pictures of covered windows,
  press buttons, tick, choose from lists and menus (while they stay shut: an
  open one takes every key), dialogs, rows, also those out of view, and
  writing into fields of GTK and Qt programs. With the person's mouse and
  keyboard, after asking: writing in Chrome and Electron, key combinations,
  scrolling, aiming at a place, drawing; in Qt also rows and lists.
- Which of several alike: a press goes to the control itself where that can
  be, and its row is read right before and right after. A list that goes on
  by itself (`hands/same.rs`, `aim`) is watched, and pressed in right after it
  went on, when the next time is furthest away; with less than ten times the
  room a press has needed, nothing is pressed and the model hears what else
  there is.
- Open: an X display of Meccha's own for the programs it opens itself. It
  would work there without asking. It needs an X server and a window manager
  that few desktops have installed, more memory, and a view of it for the
  person. What would not work: a browser profile that is open on the person's
  desktop, programs that run only once, and the graphics card for 3D as a
  rule; the clipboard has to be carried across. Estimated, not tried.
- Steps written ahead go on only while the screen is as the model knows it:
  a window that came up unseen ends them.
- `play` is an order the model gives its hands about what it has just seen,
  never a player of its own: it names its things, keys and place, runs a few
  lines of script in QuickJS for every new picture (`order.rs`, no files, no
  network), and ends when a thing is gone, another screen comes up, its acts
  have no effect or the model has not looked for `seconds` (30). What it tells
  and that it has ended go to the agent's inbox and are read at once, also in
  the middle of a thought (`src/tools/order_news.rs`). `watch` shows
  a stretch of time as one sheet of pictures.
- A game does not wait for a model that thinks, so the way to an order is
  short. An act or a look after which something moves is answered with what
  moves (`moves.rs`: a few pictures over some 200 ms; color, size, place and
  speed of each thing, and what stands still), and the answer after that says
  how much time went by. `start` begins the game once the order stands, and
  what is named may come up later. The next order takes over while the hands
  go on: keys both may hold stay held, `state`, time and counts go on. The
  answer says what came of each kind of thing (`fish: 12 came, 11 went at
  basket`), never what that is worth. `gather` meets what the model calls good
  and keeps clear of what it calls bad.
- An order may click anywhere in its place but on a control: the controls are
  read anew for each click, after the picture it was decided on, and one that
  would press a button, a link, a menu or the window's own frame ends the
  order, also when that came up under the aim just then or has no name. With
  the person's mouse another window lying there ends it too.
  Before a key goes down it asks what has the keyboard: a field or a button
  that took it in the meantime gets no key and ends the order. While the one
  that had it has it still, that one alone is asked. Where a program names
  nobody, a key that only writes or moves relies on a look of the last 250 ms
  (longer where a look takes long).
  A program tells of a new control later than it shows it (a browser on
  Windows by more than a tenth of a second), so last of all, right before the
  press, a small picture of the place is taken: a thing that was named or found
  has to be there still in its size and form, and the click goes where it is by
  then; any other place has to look as it did 0.3 s ago, but for what was named and has come there. A thing that became
  another size all at once, as it never was before, is not clicked for that
  long. What does not hold is not pressed, and the model hears of it at once.
  What has only just come may have been drawn in part: it may still become
  whole. Nobody can tell a button that looks just like the thing, or one that is drawn
  in the very frame of the press.
  `region` keeps the window's frame and letters out of what it sees.
- What comes straight on goes nowhere in a picture, it grows: `grow` is the part
  of its size it gains in a second, and at an even pace it is there after
  1 / `grow`, however large it looks. `first(list, me)` and `first(list)` say
  which one is there first, with the seconds until then and until it is past,
  counted from when a key pressed now takes effect. One over the size of what
  comes at an even pace falls evenly; a size that does not follow that, or that
  was seen while the thing touches another, is partly covered or lies at the
  edge of the place, says nothing: then `grow`, `in` and `out` are missing and
  the answer says "not known". Such a one is ranked by its size beside the
  others. A size that changed only because something moved away from in front
  of it made small discs far off look close, and cost more than it gave.
- The code runs once everything with a plain name has been seen, so it need not
  ask whether a thing is there. `name?` and `name*` it has to ask about.
  In a list each keeps its `id`, so that an order does a thing once.
- How soon to act is no fixed number: `due(it, 0.15)` is true at the last
  picture from which acting 0.15 s before it is there can still succeed, by the
  pace at which new pictures really come. The first ready call of a page uses it.
- A thing is where it was when its picture was drawn, not when that was read: a
  picture is on its way for 20 to 90 ms, each for another time. In a page the
  browser tells when it drew it, on all systems. A picture that is looked at again tells nothing new until the next
  one is overdue, or a slow page would seem to stand still between two pictures.
  `due` counts on the second longest of the last eight waits for a picture: one
  that took very long says nothing of the next.
- For programs outside the browser the moment a picture was asked for is taken
  instead. What is new in it came after the look before, so it may be older by
  the time between the two looks, and by the time the system took to bring the
  program's drawing to the screen, which nobody measures. The answer to `play`
  names the first as measured in this order, and for its last acts when each
  picture was read, decided on, and the act sent. By system:
  - Windows: a copy of the screen, or of the one window when it is covered. For
    the whole screen Windows would tell when it last changed, anywhere on it;
    that is not used yet.
  - macOS: the call that takes the picture tells no time.
  - Linux with X11: the same. With Wayland a program of its own takes each
    picture, which is slower; what it shows may also be newer than the asking,
    by as long as the taking lasted. That holds for the others too, but there
    the taking is short.
- `play` says of each kind how many went without an act because `due` never said
  it was time, with where and how long before, and for how many it came too late.
- Something went on in the order's place and has stood still for 0.7 s, or all
  things of its lists that had moved stand (a word may blink beside them): the
  agent is told at once that a round is over, perhaps, with how long it went on
  and a sheet of its last moments. `{"action":"play","start":"space"}` begins
  the next with the same order. With `"again":true` in the order that happens
  by itself, by the agent's word given beforehand; no ready call contains it.
  Each start goes through the same looks as any key or click of an order.
- While `listen` is on, an order hears what `tell` would tell, by the same
  words and with its side, at once and not at the next picture. An order that
  goes by sound may name nothing to see, and its acts need no effect in the
  picture. What waits for its player needs no order: the model looks, judges
  and acts. `crates/desk/tests/five.rs` plays five kinds that differ in this.
- What the screen says marks the session as a web page does.

## Mark and the pictures seen earlier (`src/tools/mark.rs`, `src/kept.rs`, `crates/pixels/src/mark.rs`)

Evidence has to be there before anybody knows that it is needed: when a report
is written, the state it speaks of is gone. So nobody has to think of it. Every
picture `Computer` and `Browser` give the agent is kept with its number or
path, every pixel, the program or page, what was done just before, and the
words in it with their places. They are written while the answer is packed, and
the answer waits for that; the same picture is one file. An agent and its
helpers share one row of numbers, so a number in a helper's report means the
same picture to whoever reads it.

- `keep` with `screenshot` and `shot` saves one under a name at once: the one
  that was asked for, not the small desktop that goes along when something else
  moved, and the answer names what it is of. `Mark` does the same later, by
  number, and marks: `box`, `circle`, `arrow`, `highlight`, `number`, `label`,
  `inset`, `cover`.
- A place is said in the pixels of the picture **as the agent saw it**. The
  store knows that size, so it holds for a window that was made smaller, a part
  that was shown larger and a screen of any scaling. In a picture of our own the
  words on a control do as well: a field and the label beside it are one thing,
  and several that fit are listed with their places.
- Sizes go by the picture's: a pen of a 320th of its longer side, letters of a
  52nd. Every line has a light and a dark edge, so that it is seen on both.
- What is written goes where the picture is empty: beside its place, over
  nothing else and not into another field, and an arrow comes from a side where
  nothing stands. This is seen from the edges in the picture, so it holds on
  light ground and on dark, in a program and on a page. Where there is no such
  room a line joins the words and their place.
- The line around a thing keeps off what stands beside it: between rows that are
  close it is thinner, down to two points, and lies nearer.
- The answer says of each mark which words it hides, or where something stands
  under it when no words are known.
- A control named by its words is marked as far as it is seen: a box to tick is
  often as wide as its row, and the ring goes round the box and its words.
- Letters come from a font of the system. One that no font has is named, and
  nothing is drawn; scripts whose letters join or run from the right are not
  drawn yet, and the answer says to use a number with the words in the text.
- Covers are painted first, solid, and enlarged parts are cut from the covered
  picture. The answer names words that look like a key and are still open, by
  their first letters.
- The marked picture is a new file and is shown to the agent: whether a mark
  lies where it should is for it to see.
- The words of a page are asked for right after its picture, before anything
  else can be done to it, and no answer waits for them (50 to 130 ms on a cold
  page of an encyclopedia or a handbook, 6 to 30 ms later). Of a page that moves,
  or a picture taken of a copy, none are kept: they would be of another moment.

## Record (`src/tools/record.rs`, `crates/watch/src/record.rs`)

The agent works with its other tools; the film runs beside them, on a thread of
its own.

- Its pictures are any `Views`: a window alone, also where others cover it, or
  the screen (`src/tools/watch/shown.rs`), or the page the agent works in
  (`src/tools/record/page.rs`), which goes along to another tab and needs no
  window. The camera is refused: its pictures are never kept.
- What the film shows is the agent's choice at any moment (`of`): with a
  chapter, or with `show` in the middle of one, where the sentence goes on. The
  new source is opened beside the running film and takes over with its first
  picture, so nothing is black and nothing stands; one that cannot be seen
  changes nothing, and the answer says what can. Windows are found by title,
  program or both, those of the same name by a number behind it ("#2"); a tab
  that is not in front by its title or address.
- The film is as large as the main screen (at most 2560x1440; 1920x1080 where
  there is none), or as what it began with where that is larger. So a small dialog
  may come first. Everything is in it whole, on a quiet ground, never stretched:
  what is smaller is shown up to twice as large, what is larger is smaller there,
  and has all its points again where it is shown close. A list in `of` puts several
  into one picture (`beside`), side by side or one under the other, whichever
  leaves them larger. Places are then said by words, not by numbers.
- A terminal of Meccha's own and a command in its background have no window. They
  are drawn from what stands on them (`record/console.rs`, `meccha_pixels::cells`)
  in letters that are all equally wide, with their colors and the cursor, as large
  as fits the film. What the output keeps back is a row of dots there; also where a
  line is broken. `close` and marks find words in them.
- Screens have the numbers Computer counts by, and their names; "all screens" is one
  picture of them as they stand. What is black or missing in it (Meccha's own
  window, a password manager, a program that forbids pictures of itself) is said
  when it begins. While the system asks its own security question or is locked, no
  picture is taken, and that is said; so is a picture that is nothing but black.
  Wayland gives a program no lasting view of windows or of the screen: the page and
  the terminals can be filmed there.
- The agent is told when what the film shows cannot be seen for a second or is
  gone: the last picture stands until it shows something else. It is told once,
  too, when it works in a window or a page that the film does not show. Nothing
  is changed for it: it may mean to.
- The film has its own clock. A standstill is two seconds long in it, a chapter
  at least as long as its sentence, as reading its caption takes, or as the
  agent asks (`seconds`). The answer to `end` says what was left out,
  held and not seen, with the reason. `real_time` leaves nothing out and puts
  nothing in.
- Looking and writing are two threads. Every picture and every word of the
  hands carries its time, and the film is put together by that: a chapter begins
  with a picture that is no older than the call, so what was done before it is
  in the one before, and the pointer is told before anything comes of it.
- The hands are quicker than an eye. In the film, what they are about to do
  waits until the sentence of the chapter has been heard for a second and a half, so that it is
  seen while it is spoken of; then the pointer goes there
  (0.3 to 0.8 s) and its ring is seen, and only then comes the result, for 1.5 s
  at least. The thing that changed by it lights up for a second: things that
  changed apart are told apart, and the one nearest to where it was pressed is
  meant, first of all in the same line. A caret alone is nothing, and of a new
  page nothing lights up. With `real_time` none of this is added. A page brings its own pointer, so there only
  the sentence is waited for.
- Who speaks is chosen where Meccha's voice is chosen, not here. A sentence is as
  long as the sound that was made of it, never an estimate. The answer to `end`
  says whose voice it was; nothing is fetched for a film.
- `close` shows one place near for a chapter, at most three times as large and
  never less than 440 points across, together with what names it: the words to
  the left of a field or right above it. With `marks` that say something it is
  as close as leaves room for them; less than 1.25 times is none, and all of the
  picture stays. It stays within the window, the page or the one of several the
  place is in, also on the way there and back; where that does not fill the
  picture, it is in the middle. `marks` are those of Mark, with letters that
  fit the larger picture. One that lies over something new is not drawn as long
  as that is there: the result is to be seen. The agent names both; nothing is shown close by
  itself. Places are said in the newest whole picture it was shown of what is
  filmed, or by the words on a control there. One that cannot be shown begins no
  chapter and says why, and what was pressed outside of a close picture is told
  at the end.
- `sound` puts what the computer plays into the film, all of it and never a
  microphone (`meccha_ears::for_a_film`). The person is asked what they are asked
  for listening to everything, for it may be their music or a call. Without it
  no sound is opened. Each piece of it is where its pictures are: where the film
  waits it is silent, and while something sounds nothing is left out. Under a
  sentence it is a quarter as loud. Where it cannot be heard the film is made all
  the same; the answer to `begin` says why, and the one to `end` how many seconds
  of sound are in it.
- `captions` puts the title of each chapter into a strip under the picture, so
  that nothing of it is hidden.
- One film for an agent at a time. It ends with the agent's reply, with the
  person's Stop or "stop recording", with the chat and with Meccha;
  `goes_on` is for what the person does themselves, and then only the reply does
  not end it. Each of these finishes the file.
- The person reads where it goes when it begins, and a sign stays as long as it
  lasts (`recording` in docs/LIVE.md).
- The file goes by the rules for writing one, and one that is there already is
  never written over.
- The hands say where the pointer is and when it presses (`Watch::at`), in
  places of the desktop; it is put into the picture's own points. A film that is
  busy goes without it: the hands never wait for one.
- Menus and lists that drop down are laid into the picture of their window; what
  reaches out of it is cut off at its edge.
- `cover` writes a second film with solid black in the places and seconds named.
  A list that is not understood in every part covers nothing and says so. What a
  title, a caption or a sentence tells is not covered by it.

## ContextStatus and Handoff (`src/tools/context_tools.rs`)

- `ContextStatus` reports `Context: 41,200 of 200,000 tokens used (21%),
  158,800 left. Automatic compaction starts near 170,000 tokens.` and the
  largest tool results in the history (tool, id, size, first line);
  `clear=[ids]` replaces those results with a one-line stub before the next
  request.
- `Handoff(summary, next_steps, keep_files)` ends the context window on purpose:
  before the next request the history is replaced by the agent's own
  summary (no summarizer call), with `## Next steps` and `## Re-read first`,
  through the same path as automatic compaction (hooks, transcript,
  `Compacting`/`Compacted` events).

## Sandbox (`src/tools/sandbox.rs`)

- Off unless `"sandbox": {"mode": "read-only" | "workspace-write"}`, or
  the permission mode is `sandbox` (`Shift+Tab`, `/permissions`): then
  workspace-write with an empty allowlist (network off below Landlock ABI 4),
  and what it holds runs without a question. `sandbox: false` on a call asks,
  and so do a redirect into a protected file and a line sent to a Terminal
  or Repl session that began outside the sandbox. An untrusted folder's
  sandbox settings are ignored.
  `network`: `off` (default), `on`, or `allowlist` with `allowHosts`
  (`example.com`, `*.example.com`). `allowWrite` adds writable paths;
  temp, the workspace (workspace-write), extra directories and tool caches
  are writable. `backend`: `auto`, `bwrap`, `landlock`, `seatbelt`.
- Linux: bubblewrap when it works here (read-only root, writable binds,
  `--unshare-net`), else Landlock (the raw syscalls; ABI 1–7) plus a
  seccomp filter (no mount, pivot_root, kexec, reboot, swap or module
  syscalls; `socket(AF_INET*)` denied with network off; raw and datagram
  sockets denied for allowlist)
  applied by re-executing `meccha __sandbox <policy> -- <command>`, which
  fails closed (exit 125 for a bad policy, 126 when the sandbox cannot be
  applied) instead of running the command unconfined. macOS:
  `sandbox-exec` with a generated profile.
- Allowlist mode runs a local HTTP CONNECT and plain-HTTP proxy on
  127.0.0.1; with Landlock ABI ≥ 4 only the proxy port may be connected to,
  and children get `HTTP(S)_PROXY`. Refused hosts are reported with the
  setting that would allow them.
- Wrapped: Bash (foreground and background), Terminal, Monitor commands,
  Repl, and the daemon's managed jobs.
- With `autoAllow` (default on) a sandboxed Bash command needs no approval
  where the mode would ask only because it might write or reach out:
  read-only sandboxes in default, acceptEdits and dontAsk, workspace-write
  in acceptEdits. Never with network on, never when the call sets
  `sandbox: false` (then the normal rules apply); deny rules always apply.
  Bash gains a `sandbox` parameter only while a sandbox is active.
- When the sandbox cannot be set up, commands run as before and the startup
  notice says why (`sandbox requested but unavailable: …`); `/doctor` shows
  the active policy (`workspace-write · net off · landlock`). Output of a
  sandboxed command ends with `[sandbox: …]`, and a failure that looks like
  a sandbox refusal names the setting to change.

## Time (`src/clock.rs`, `src/tools/behind.rs`, `src/again.rs`, `src/here.rs`)

- A result that took five seconds or more ends with what it cost, and with
  the cost of one piece when it made several numbered files: `[took 1m 00s:
  3 files frames/f_#.png, 20 s each; 6m 10s of 12m 00s left, room for about
  17 more like these]`. Quicker results carry nothing, and without pieces to
  reckon with the time left is not repeated: behind every step it read as a
  countdown, and models handed in at half time.
- Limits: `--time-limit`, a `timeout` command above the process (read from
  `/proc`), the mission's minutes, or the person's own words (first look
  quotes them, and a quote that is not in the request is dropped). The live
  state tells the limit at the start and at a half, a quarter and an eighth
  left, with what is new in the folder.
- Only `--time-limit` and `timeout` end the process, so only they stop the
  work early: about three model steps before the end everything running is
  stopped and the model is asked for its last message, without calls. A
  signal before that prints what lies in the folder.
- A foreground command the model called itself is waited for as long as four
  of the model's own steps take (20 to 120 s), then goes on in the background
  as a task; the rest of that batch is not run, and its end comes as a
  `<background-task>` notice. A command whose earlier run took far longer is
  not waited for; one that differs from an earlier run in a single number is
  taken to grow with it. A `timeout` says how long to wait for a
  command and stops none: stopped, it would be started again from the
  beginning. Calls from Script
  and other tools wait for the end, as they need the result.
- An answer given while such a command still runs does not end the work: that
  is said once, before the turn is over. A one-shot run says it of every
  command in the background that would end with it. An answer that names a result lying
  only in the scratch folder stands, and where the result is now comes after it.
- `Generate` downloads and runs do the same. A download that breaks is taken
  up again while that brings more, is not started when the measured line is
  too slow for the time left, and is stopped (what came is kept) when it
  turns out so.
- The same command on the same program files with nothing changed in between
  and another outcome is said once to hang on chance or timing. Times, speeds
  and shares in the output are not an outcome.
- When something is to be made, `machine.json` in the config folder gets what
  runs here, tried in the background at the lowest priority: Blender's
  renderers with their times, encoders, compilers, Python packages, fonts,
  sound, installed models. Each is tried again when its program changes, the
  cheap ones once a day; what was only too slow at that moment is not known
  and tried again another day. What the programs can do stands in the
  environment of every later session, the lists only where something is made.
  Failures that name none of the person's files are
  kept by program and recognised in later sessions.
