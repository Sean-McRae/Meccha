# Welcome and composer

## Welcome

A small rounded `BRAND` box sized to its content, never wider than the
composer rules (a long path fills it to exactly their width):
`Meccha  vX`, then `model · host` and `cwd · branch` (muted,
middle-ellipsized). The model is always the model, never the protocol (that
lives in `/status`); the `default` placeholder is left out, leaving the host.
The robot fox (`src/mascot.rs`) is hand-pixelled half-block art on a 20×14
pixel canvas (7 rows), drawn from data: five sprites (front, crouch, side,
back, curled up), small patches (stride, breath, ear twitch, tail flick),
eyelids and glances applied to any sprite's eye pixels, and a keyframe list
for the intro. It sits centered in a 30×11 corner on the left of the box (the
box's size does not depend on the fox's), with the text vertically centered
beside it; on terminals too narrow for that the corner narrows to the fox plus
a column either side before the fox is dropped. When animated, its corner
starts empty; once the composer is up the fox drops in from above the canvas
(clipped to it, never over the border or text), lands with a squash, blinks,
turns a circle like a cat (side, back, other side, front, legs striding), and
curls up with its tail round the front, in about 2.7 s at ~18 fps. Then it
idles at 10 fps, writing only when something changes: a slow breath (the back
rises a pixel), irregular blinks, an occasional glance, ear twitch or tail
flick, a slow eye/gem glow, and now and then a doze with drifting "z"s. Left
alone for a minute it falls asleep: fully still, with no timer running, until
the next prompt. Each
frame is one `write()` of the changed rows (cursor saved and restored).
Typing, searching, or pasting holds the resting frame (and skips the rest of
the intro); it stops for good (resting frame) once anything is submitted, on a
resize, or when it could have scrolled off screen. No fox without color, in
monochrome, narrower than 60 columns, or shorter than 23 rows; the still
resting fox when not a TTY or with less than full motion; 256-color
terminals get the nearest colors, with a few hand-picked so shades stay apart.
When the provider cannot work (built-in defaults with no key, or a known
hosted API without a key; any other server, of either protocol, may run
keyless, so only its own 401/403 says otherwise) the box ends with
`⚠ No provider configured` and the next step, `/provider to connect one`. One muted tip may follow the box (`/init to set up MECCHA.md · /help for
commands`); segments that do not fit are dropped, never wrapped. Outside a
project nothing suggests `/init` or "explain this codebase": the home
directory gets `You're in your home directory · start Meccha in a project
folder for best results`, a folder without code `No code in this folder yet
· /help for commands`. A resumed session (`-c`, `-r`, `/resume`) replays its last six
prompts through the same block renderers as a live turn (headers, result
summaries, merged reads, `Denied · "note"`, subagent `Done` blocks; a
compacted session shows `Conversation compacted` and the summary's first
lines), then
`Resumed "<title>" · N messages · last active 3h ago` (the age only when it
is not "just now"). Config warnings follow as `⚠` lines. `/clear` and Ctrl+L show a one-line
header instead: `Meccha vX · model · cwd · branch`. When it does not fit,
segments drop (version, then branch, then model) before the path is
shortened below ~28 columns.

While work is open, one muted line above the composer says how far along it
is and what is next, so it reads on its own: `goal 1 of 3 met · 2 of 4
todos done · next: <todo> · /todos · 1 background task · /tasks`. Parts
appear only when they apply (an active `/goal`, open todos, background
commands still running). The todo is what the line is for and takes the
room that is left: when it would get under 16 columns, `/todos` goes first,
then the counts take their short forms (`goal 1/3 · todos 2/4 · next: … ·
1 in background · /tasks`, which keeps the todo readable at 80 columns);
only if even that is too wide does the todo go. The line prints after every
model turn, but after a command (`/cost`, `!ls`) only when it changed.

A background command that ends while the composer waits (after the turn
that started it) is announced once, in one muted line written into the
blank row above the composer, so the draft and cursor stay put:
`✓ bg_2 finished · exit 0 · /tasks` (`✗ bg_3 failed · exit 1`, `✗ bg_4
killed by SIGTERM`; several join on one line; a command the user stopped is
not announced). One that ends while a command (`/cost`, `!ls`) runs is
announced when the composer opens again; the turn reports on its own
commands.

Long-running work in the transcript:

- `● Update Todos` lists the whole plan the first time in a turn; later
  updates of the same plan (same items, same order) show only the items
  whose status changed and `3 of 5 done` (`All 5 todos done` at the end),
  so hours of work don't repeat the list at every step. A changed plan
  prints in full again. Checklists everywhere use `☒` done (muted, struck),
  `◼` in progress (bold), `☐` open, `✗` blocked.
- `● Update Goal` shows the goal when it is set, the criteria as a
  checklist, and `Goal met` / `Blocked: <first blocker>`; an update that
  only records notes reads `next: <step> · 2 facts noted`.
- When a turn ends with the goal still open, Meccha continues by itself
  (`· Goal not met yet · 6 open items · continuing (1 of 3)`; progress
  resets the count). When it stops, it says so: `· Paused with 6 open goal
  items · progress is saved · send a message to continue`.

## Composer

```
───────────────────────────────────────────────────────── plan ─────
❯ Try "refactor @src/main.rs"
────────────────────────────────────────────────────────────────────
  ? for shortcuts · shift+tab for modes
```

- The line above (see [The line and the working row](transcript.md#the-line-and-the-working-row)) and a `─` rule below, one
  column short of the terminal width (at most 120). No row ever fills the last
  column: the terminal would join it with the next row when it reflows after a
  resize. The chevron is `BRAND`; line and chevron tint `MODE_SHELL` when the
  text starts with `!`, `MODE_MEMORY` for `#`.
- Words wrap at word ends, continuation rows hang under the first one, and a
  tall draft (over two fifths of the screen) shows the part around the cursor,
  with `rows 12–20 of 64` in the rule below.
- The permission mode is written into the line when it is not the default:
  `accept edits`, `plan`, `bypass permissions`, in `MODE_*`.
- Footer: what the keys do now: `? for shortcuts · shift+tab for modes`,
  `enter to send · …`, the mode the text is in (`shell mode · enter to run` /
  `memory mode · enter to remember`), or `Press ctrl+c again to exit` / `Press
  esc again to clear` (these two last 1.5 s). At the right `Context left until
  auto-compact: N%`, only below 20%.
- The placeholder rotates (after model turns only) through example prompts
  that fit any project, naming the most recently edited source file of at
  least 200 bytes (never an empty `__init__.py` or a stub). Outside
  a project it offers general prompts; without a working provider it says
  how to start (`Type /provider to connect a model, or ask anything to
  start`, `/provider to connect a model` on narrow terminals).
- Sending a prompt while the provider cannot work opens the `/provider`
  dialog (`Connect a provider to send this prompt`) instead of failing the
  turn; once connected the prompt is echoed and sent, and Esc puts it back
  in the composer untouched.
- An `@path` that looks like a path (has `/` or `.`; `@team` and emails do
  not count; `#L10-20` and `:12` suffixes are ignored) but names nothing on
  disk adds one muted `⎿  Not found: @nope.rs · sent as written` under the
  echo; the prompt is still sent.
- Typing `/` replaces the footer with a live menu (max 8 rows): `▌` marks the
  selected row, matched letters are bold `BRAND`, the columns stay where they
  are, muted description, the group at the right from 90 columns, footer `↑↓ to navigate · enter to run · tab to complete`. No
  match shows `No matching commands · did you mean /x? tab to use it` (or
  `· /help lists every command` when nothing is close); Enter
  then keeps the text instead of running it. Esc hides the menu. After
  `/cmd ` the footer shows the command's argument signature. `@` shows files
  and directories (`src/`; choosing one keeps completing inside it), every
  match counted (`1 of 67`), ranked name prefix, path prefix, name substring,
  path substring, then fuzzy (letters in order); no match reads
  `No matching files`.
- Esc on a draft arms (`Press esc again to clear`); the second Esc clears it
  and puts it in history, so ↑ brings it back.
- Pastes over 8 lines or 800 chars read as a muted `[Pasted text #N +M lines]`
  label. In the draft a paste is one character (`src/composer/paste.rs`), so
  nothing can split, edit or imitate it, and one Backspace deletes it. The
  model gets the text; the echo keeps the label. The text is stored with the
  history entry (`history-pastes.jsonl` beside `history.txt`, readable by its
  owner only), so ↑ in a later session brings it back.
- Ctrl+X Ctrl+E opens the draft in `$VISUAL` or `$EDITOR`.
- Pastes never carry terminal sequences: colors, titles and control
  characters in pasted text are removed whole (no `[0m` remnants), in every
  text field. Indentation, tabs and newlines stay.
- Files dropped onto the terminal (a paste that is only existing paths:
  absolute, `~/`, quoted or backslash-escaped, `file://` URIs, or Windows
  `C:\…` paths under WSL) become `@src/main.rs` mentions, relative to the
  project when inside it, or a quoted path when the name has spaces.
- `/copy` copies the last answer; when it has code blocks a picker offers
  the whole answer or one block (`/copy N`, `/copy all` skip it). It sends
  OSC 52 (works over SSH), loads tmux's buffer inside tmux, and uses
  `wl-copy`/`xclip`/`xsel`/`pbcopy`/`clip.exe` when present. When only OSC
  52 went out the confirmation says so, since some terminals ignore it.
- Ctrl+R searches the history: the prompt shows the find with the match marked,
  and the row below reads `search history: query    enter to run · tab to edit ·
  ctrl+r for older · esc to cancel`.
- Key hints everywhere (menus, pickers, dialogs, viewer footers) use one
  grammar, `key to verb`, with the same words: `↑↓ to navigate`, `enter to
  select`, `esc to cancel` (`esc to close` / `esc to go back` in the viewer).
- Implementation: `src/composer.rs` is the session's one prompt (`editor`: text,
  cuts and undo; `history`; `paste`; `view`: layout). `composer::read` waits for
  a key that asks for something (`Asked`); during a turn `TurnInput` feeds the
  same object.
- `?` on an empty line swaps the footer for a two-column shortcuts panel.
- After submit the text is printed above as the user turn echo:
  `> prompt` (or `! cmd` / `# lesson` with a tinted marker) in muted text on a
  faint full-width band. Slash-command output follows after one blank line.

### Prompt polish (`src/polish.rs`, `src/interactive/polish_ui.rs`)

Whatever is typed is translated into a clear prompt before the agent reads
it. The translation keeps the intent and every concrete detail (names,
paths, `@mentions`, numbers, quotes, code, constraints) and the stated
priority and certainty. It puts lay or vague wording in the precise terms of
the request's own field, and resolves "it", "that file" and "make it better"
from the conversation (its newest turns and tool targets) and the project
(a shallow list of its files). It never adds requirements. Anything it
cannot resolve stays as written and ends as an `Open question: …` line,
never a guess.

- Proportion is a rule, not a style. A small ask stays one or two sentences.
  A few parts get a short paragraph or a short list. Only a large,
  many-part ask gets a goal line and a compact list. Headings, preamble and
  specs for small asks are never added. The word budget grows with the
  task (`word_budget`). A translation over twice its budget is rejected as
  inflated, and so is one that adds headings or turns a small ask into a
  list. "Better" means better at what already exists: a vague ask never
  becomes licence for new features.
- The outcome the person wants to end up with (an answer, an approach, a
  decision, a change, a finished thing) is kept, read from the whole
  message and its context however it is worded: polish only makes the
  wording clearer. Two live runs had turned a request for an approach into
  an order to build ("Design and build…", "Redesign the landing page…"), and
  the agent spent its turn building or hunting for files instead of
  answering. Supplying the field's standards is the agent's job (the expert
  stance below), not polish's: an experiment that added a per-stage
  checklist block to polished prompts made a deliberating model 3–15×
  slower (a two-paragraph story went from 11 s to 157 s) without better
  answers, and was removed.
- Skipped without a model call: slash commands, `!` and `#` lines, short
  replies (`yes`, `continue`, `2`), messages that are already well formed
  and specific (`looks_clean`), and messages over 12,000 characters. Vague
  words ("it", "better", "fix", "again") make a message eligible however
  short it is.
- The echo is what was typed (`> make it better`). While the translation
  runs, the working row reads `Polishing your prompt   2s · esc to send as
  typed` and the prompt under it takes the next message. Esc sends the prompt as typed (`⎿  Sent as typed`). When the
  translation is done, one muted block sits under the echo:
  `⎿  Polished · Improve the error messages in src/cli.rs: …` (at most six
  rows, then `… +N lines (ctrl+o to expand)`). Skips and `UNCHANGED`
  answers print nothing.
- What was typed is what is sent, stored, shown, resumed, named in the title
  and rewound to. The rewording goes along as a second block for the agent,
  `<reworded_message>`, with a note that the person's own words count where
  the two differ. (Up to 0.15 it was the other way round; such logs are read
  the same way, `Message::typed_in_old_log`.)
- An answer that is no rewording is dropped (`accept_reply`): one that argues
  about the message or asks back (`talks_back`), brings in numbers nobody
  wrote (`invented_number`), or makes a paragraph of a word.
- Fenced code is held out of the translation (`[[code N]]`) and put back
  verbatim; paste chips stay collapsed while it runs and are expanded
  after. A code block or paste the reply dropped is put back after it, in
  the original order (a live model dropped the chip of a pasted function,
  and the whole polish used to fail). Any other missing detail is appended
  as `Exact details from the original: …`.
- Whatever is typed while an agent works (steers, queued messages, `/quick`
  requests, messages to a sleeping daemon mission) is delivered as typed,
  with no model call in between. A steer is not kept for the next step
  (`agent/broken_off.rs`): calls that change something hold, a running
  command goes on in the background, and the reply that is being written ends
  there. The next request has the same beginning, then the text the person saw,
  the calls that ran with their results, and in `<reply_broken_off>` the
  thought so far and what was written of a call; a long text of such a call
  lies in a file under `not-begun/` of the session, to be copied and not
  written again. No list of words decides what a message means and no second
  call judges it: the model does, with everything it had. A thought is lost
  where the server does not show it. A server that holds one prompt first
  reads to the first word: what it has read then stays. A loosely worded steer is
  also put in precise terms (`agent/steer_reading.rs`), beside the work: the
  rewording starts when Enter is pressed, goes along if it is there at
  delivery, joins before a later model call of the turn if it comes later,
  and is dropped when the turn ends first. The typed words always stand and
  win where the two differ; `⎿  Polished · …` shows the rewording. On a local
  server that holds one prompt a second call would push the agent's out and
  cost a full re-read, so there two lines beside the steer have the agent
  settle its precise meaning itself; `polish.model` names another model to
  reword with instead.
- The translation is a side call (`Lane::Side`): its own slot, and no
  reasoning where the model's profile can turn it off.
- Failure never blocks a message. Errors, timeouts (4s by default),
  empty or inflated replies all send the original, with one muted
  `⎿  Sent as typed · polish failed: <reason>` row.
- `/polish` picks the mode: `on` (default: polish, show it, send), `preview`
  (show the whole polished text, then `Send polished` / `Edit polished`
  (into the composer, sent as edited with the original attached) /
  `Send as typed`; Esc returns the typed prompt to the composer), and `off`.
  `/polish plain` rewrites the last answer in plain words for a person
  (outcome first, every path and number kept). The mode is saved under
  `polish` in the config, which also takes
  `{"mode": "on", "model": "small", "timeoutSecs": 4}`.
  `model` defaults to the session's model; `small` uses the provider's
  `small_model`, or give a model id. The translation goes through the same
  provider client as everything else, so it works with any provider.
- Headless runs (`-p`, `--input-format`) are sent as given: scripts need
  the bytes they wrote. Agents word what they ask each other themselves;
  Talk's conduct lines say to make it stand on its own.

### Voice (`src/dictate/`, `src/interactive/voice_ui.rs`)

Speaking fills in text. That is all it does: the words land where the
cursor is, as ordinary text, and everything after that (editing, polish,
sending, the transcript) treats them like typed ones. The engine is "Voice
engine" below; this is what the person sees.

```
▂▁▃▅▇▆▄▂▁▁▃▆█▇▅▃▂▁▁▂▄▅▃▂▁                  bars, newest at the left, fading
─────────────────────────────────────────────────────────  in MODE_VOICE
❯ Fix the parser and rerun the tests so we                 changing words MUTED
─────────────────────────────────────────────────────────
  ● Hearing you 0:07                       enter to finish · esc to cancel
```

| Row below | The line | When |
| --- | --- | --- |
| `○ Opening the microphone…` | plain | not open yet |
| `● Listening` | the voice's color, spreading from the left in 200 ms; dims after 5 s of silence | open, nobody speaks |
| `● Hearing you` | as above, bars leave it | open, speech is heard (held 500 ms, so it does not blink between words) |
| `○ Finishing…` | a glint runs from right to left, 600 ms a run | closed, the last pass runs |
| `✓ 10 words · enter to send` | as before | the words are in the prompt |

- **The scale follows the speaker.** A bar is the mean of 40 ms and stands
  between the room (what the sound falls back to) and the speaker's peaks, at
  least 10 dB apart, so a quiet microphone draws the same voice as a loud one
  and an empty room stays flat. A bar never changes its height once drawn: it
  travels. During a turn the bars get a row of their own under the working row;
  in a dialog a small waveform stands in the row below the text.
- **The dot never lies.** It is filled, and the line above the text is
  tinted, exactly while the engine reports the microphone open, not from the
  key press. Shape, colour and words all say it, so it reads without colour
  and without motion.
- **One dictation, any field.** Each field (idle composer, live composer,
  subagent view, dialog rows and notes) keeps an `Option<Dictation>` beside
  its `LineEditor`, offers each key to `dictate::feed`, calls
  `dictate::tick`, and draws `Dictation::shown` and `Dictation::rows`. The
  rules live there once. Only one runs at a time.
- **`ctrl+t`.** One byte in every terminal, unused by Meccha, tmux and
  screen, not taken by terminal emulators (as `ctrl+v` and `ctrl+space`
  are). While a dictation runs, and only then, the terminal is asked for key
  releases (kitty protocol, `CSI > 31 u`, given back with `CSI < u`, also on
  suspend and exit). Where it answers, holding the key talks until it is let
  go; a release within 400 ms was a tap. Elsewhere a held key repeats as
  presses: their rhythm tells them from a second tap, so holding never
  switches the microphone off and on, and the key counts as let go once the
  repeats stop for 500 ms.
- **Any key takes over.** Nobody has to end voice before typing. If nothing
  was said yet it closes at once; otherwise the words land first and the
  keys follow in order, already shown while the last pass runs.
- **Speech is never consent.** Enter while speaking only finishes. In a
  dialog the words go to the text row (on an approval, the note of "No"), no
  key answers until the dictation is over, and masked rows take no speech.
  A dialog that opens on its own waits until the person has finished and has
  sent the words, or has left them alone for the time it takes to read them
  (3 to 20 s; `dictate::wait_until_finished`, called before `PromptActive`),
  so the Enter that sends them never answers it. The row says `Meccha needs
  you · enter to send this first`. If it does open over unsent words, it
  ignores answers for a second.
- **Nothing is lost.** An error, an unplugged microphone or an empty last
  pass keeps the live words. A cancel keeps them for `ctrl+y`, in whichever
  field is next. A dictation outlives the turn it began in: `TurnInput`
  hands it, with its draft, to the idle prompt or the next turn.
- **Steady.** The text area keeps the most rows it has needed at this width, so
  landing words move nothing; labels are padded to one width. A frame that
  changed nothing sends nothing.
- **Words to check.** Words the engine gave less than 0.5 are underlined
  until edited or sent. The footer says `1 word to check · tab to go to it`;
  Tab selects it and typing replaces it.
- **Problems** get rows of their own under the hints, whole, with what to do. A minute without speech ends a dictation.
- **First use.** `/voice` says what is downloaded, its size, source, licence
  and folder, and asks. Esc stops the download; `/voice` goes on from there.
  Until then `ctrl+t` keeps its old meaning and nothing mentions voice
  beyond `/voice` in the menu and in help.
- **Settings** are `voice` in the user's `config.json` and never a
  project's: `{"on", "microphone", "language", "send", "animation"}`.
  `/voice settings` edits them. `send` sends when the person finishes, but
  not with a word to check, after an error, or when the text starts with
  `/`, `!` or `#`. `"animation": false` or less than full motion leaves
  out the waveform.
- **The model loads early** (`warm_up`) at the start of a session only for
  someone who used voice in the last seven days.
- **Vocabulary** (`dictate::vocabulary`): names from the conversation, the
  project and branch, agents, skills and commands, then recently edited
  files and the symbols they define (the outline the code tools use), at
  most 600. Gathered in the background after each turn, only when voice is on.
- **Trying it by hand.** In a debug build `MECCHA_VOICE_SCRIPT` takes stage
  directions: `"[download:148] Fix the ~parser [pause:2] and wreck>rerun it
  [unplugged]"` (`src/dictate/demo.rs`).
