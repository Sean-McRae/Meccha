# A live session over a pipe

`meccha live` is one whole interactive session without a terminal: everything
the terminal can do, for a program that draws it itself (the desktop app). One
process per open chat. Both ways one JSON object per line, UTF-8. Unknown
types and fields are ignored, so either side may be newer. It takes the options
of an interactive session (`--cwd`, `--resume ID`, `--model`, `--effort`,
`--permission-mode`, `--allowed-tools`, `--add-dir`, `--name`). It ends when its
input closes: it stops what runs, saves the session and leaves. When it cannot
begin (no such folder or session) it says why on its error stream and leaves
with code 1, without a `ready`. A session that got no message leaves no session
file, so one may be opened only to ask for the commands. `meccha live --help`
says "meccha live" in a program that can do this.

`live` is an interactive session in every respect: hooks, missions, the away
rules, kept browser sign-ins, Talk, steering, polish settings, the todo list.
It never denies because "nobody can be asked": it asks.

## To Meccha

| Line | Meaning |
| --- | --- |
| `{"type":"user","id":"m1","text":"…","files":["C:\\a.png"],"when":"now"}` | A message. Nothing runs: a turn begins. A turn runs: `now` (default) reaches it at once: its hands hold, and a reply being written may be broken off; `next` waits for its end. |
| `{"type":"unqueue","id":"m1"}` | Take back a message or command that waits. Answered by `queue`. |
| `{"type":"interrupt"}` | Stop the turn (Esc). The session stays. It counts for what was sent before it, also where that has not begun yet; what is sent after it is not stopped. Without a running turn it ends listening to this computer, watching along and recording, if that goes on. |
| `{"type":"answer","id":"a1","choice":"allow"}` | The answer to an `ask`, see below. |
| `{"type":"command","id":"c1","line":"/memory"}` | A slash command, `!shell command` or `#lesson`, as typed in the terminal. While a turn runs, one that only looks (`/status`, `/context`, `/tasks`, `/memory search …`, `/mission status`, `/help` and the like) is answered at once, beside it, and so is what a person does to memory by hand (`/memory forget …`, `/memory brain …`); one that changes something waits for the end of the turn, in the `queue`. |
| `{"type":"dictate","id":"d1","do":"start"}` | The person wants to speak: the microphone opens, with the settings of `/voice`. `stop` finishes, `cancel` throws the words away. Answered by `dictation`. Send it only at the person's own act; nothing else opens the microphone. |
| `{"type":"talk","id":"t1","do":"start","hands":"free"}` | The person switches voice mode on: they speak and hear instead of writing and reading, with everything this session can do. `hands`: `free`, the microphone is open until the mode ends, or `key`, only between `press` and `release`. `do` is also `stop` (the end), `mute` and `unmute` (the microphone closes and opens), `hush` (silent now; it goes on listening), `press` and `release`. Answered by `talk`. Send it only at the person's own act. |
| `{"type":"set","mode":"acceptEdits","model":"…","effort":"high"}` | Change what is given. `null` for `model` or `effort` is the default again. `"autonomy":"full"` lets everything run without a question: files, commands, programs, the browser and listening, sending, deleting, giving access and buying included; `"ask"` ends it, `null` is the setting again. The mode from before comes back by itself, so none has to be sent with it; a `mode` that asks (`default`, `acceptEdits`, `sandbox`) ends it. It settles the open `ask`s too, each as its `autonomy` says: say so before the person switches. Send it only at the person's own act. Answered by `state`. Counts at once, also in a turn. Where the shell of an agent started this Meccha, full autonomy is refused with a `notice`. |
| `{"type":"get","id":"g1","what":"commands"}` | `commands`, `state`, `models`, `agent` (with `agent_id`: that helper's whole session, see `helper` below), `agents` (every helper this session ever had, as in `state`, with `summary`, the beginning of its answer), `words` (everything the session and its helpers ever wrote to each other, as in a `word` line, with `unread_by` in it), `output` (with `task_id`: the end of what a background command printed, `{"text":"…","from":0,"to":920,"size":920}` in bytes; with `before`, a `from`, what stands before that). A row of `commands` has `name`, `description`, `group`, `subcommands`, `aliases` where it has other names, and for a skill `kind` (`skill`), `plugin` (the one that brought it, or null) and `changed` (its file, in milliseconds). Answered by `{"type":"got","id":"g1","what":"…","value":…}`, or `error` in place of `value`. |
| `{"type":"stop","task_id":"…"}` | Stop one background command or helper. |
| `{"type":"watch","agent_id":"…"}` | Somebody opens that helper's session: `helper` lines tell all of it, then what comes. With `task_id` in place of `agent_id` the output of a background command, as `job` lines. `"on":false` ends it. |
| `{"type":"tell","id":"t1","agent_id":"…","text":"…"}` | Say something to a helper that works. It reads it before its next step, and a `helper` line shows it then. Answered by `got` with that id, `value` true or an `error`. |
| `{"type":"show_window","id":"g2","window":7}` | The person wants to see the window a `view` named. Answered by `got` with that id, `value` true or an `error`. |
| `{"type":"camera","on":true}` | The person clicked the camera button: their camera opens, and may be opened again in this session without a click, until it ends. `"on":false` closes it at once. Send it only at their own click, never for a word that was heard: that click is what a loudspeaker cannot do. Answered by `state`. |
| `{"type":"unwatch","id":3}` | The person ends one of the things in `watching`, by its `id`; the others go on. Answered by `state`. For one that is over already nothing happens. |
| `{"type":"typing"}` | The person begins to write: once, as the empty message box gets its first content (a letter, a paste, a file, a draft that comes back, a suggestion), and again only after the box was empty or a message was sent. It says nothing of the content. It may come before `ready`, and while a turn runs. A server of their own then reads what the next request begins with. Nothing answers it. |
| `{"type":"presence","focused":true}` | The window has, or lost, the focus: for the away rules. Any message, command, answer or change says as well that somebody is there. |

## From Meccha

Every event of `--output-format stream-json` with partial messages
([Scripting](scripting.md#input-and-output)), where `result` ends a turn and not the process, and counts what that
turn used; one that was stopped is no error. And:

| Line | Meaning |
| --- | --- |
| `{"type":"ready","protocol":1,"version":"…","session_id":"…"}` | First line. |
| `{"type":"turn","id":"m1"}` | The turn for that message or command began (`id` null: Meccha began it itself, `why` says for what). Exactly one `result` ends it, with the `subtype` `interrupted` when it was stopped, or `not_sent` when the message never reached the model (a `draft` gives it back), or `in_use` when another window or terminal works in this session just then: nothing was written, so send it again once that one is done. Where nobody was asked, by the person's choice (full autonomy or bypass), it has `account`: `{"did":[{"kind":"sent\|bought\|deleted\|shared","what":"…","where":"Mail","to":"Anna"}],"left":[{"what":"…","why":"…"}],"decided":[{"question":"…"}]}`. Empty parts are not there, nor is an empty `account`. |
| `{"type":"holding","id":"m1"}` | The running turn has heard that message and holds its hands until it has taken it in. `"at":"step 3 of 7"` says what is held, and is left out when nothing was going on. It always ends: with `steered`, with the turn's `result`, or, when the message was taken back and the work goes on, with a `queue` that does not name it. An open `ask` stays open: only an `answer` answers it (and full autonomy settles it, see `set`). A reply that is broken off ends with its `assistant` line as far as it was shown. A call of it that had not begun is not in there, and the `tool_result` of one that waited for the message says `is_error` false and `not_run` true: it did not fail, and nothing was changed by it. |
| `{"type":"steered","id":"m1"}` | The running turn took that message in. |
| `{"type":"system","subtype":"status","status":"notice","checking":true,"message":"…"}` | The answer is there and a helper looks at the result. A message written now ends that and is taken in; `interrupt` ends it too, and the answer stays. Without `checking` a notice is a word to the person. |
| `{"type":"queue","ids":["m2"]}` | Messages and commands that wait. After an `interrupt` the messages stay until the person writes again. |
| `{"type":"state", …}` | On any change, at most 5 a second: `mode` (the one that was chosen, also while full autonomy is on), `modes` (those possible here), `autonomy` (`"ask"`, or `"full"`: then nothing asks, whatever `mode` is, but it does nothing while that is `plan` or `dontAsk`), `model`, `effort`, `context` (see below), `todos`, `tasks` (background commands: id, command, status, tail, `started_at`, `ended_at` or null), `abilities` (a number that changes when a skill, a command, a plugin or a tool server came or went: ask for `commands` again), `new_skills` (names of the skills this session made, each opened with `/NAME`), `agents` (those of this process: id, `parent_id`, `agent_type`, description, model, status, `started_at`, `tool_calls`, `called` (`h1`: what the other agents call it, where they can write to it), `screen` (`own`, as long as it has a screen of its own), and when one is done `duration_ms` and `tokens`), `mission` (goal, criteria with their state, phase, next, blockers, and `sends`: what it may send without asking, as `[{"place":"Mail","recipient":"Anna"}]`, `recipient` `""` for nobody in particular) or null (one that is `active` while no turn runs was cut off: `/mission resume` goes on with it), `brain` (the one this chat works with: `id`, `name`, and `rev`, which grows with every change to it) or null, `needs`, `title`, `trust`, `listening`, `listening_waits`, `watching`, `camera`, `recording`. `listening` names whose sound Meccha hears beside its work, `["Firefox"]`, also "Meccha's browser" and "everything this computer plays", those of its helpers too; `[]` when it hears nothing. `interrupt` ends it. `listening_waits` are those names in `listening` of whom nothing is heard yet, because the system has not opened the sound: on macOS its question to the person may be waiting for an answer. Usually `[]`; it empties by itself once the sound is there. `watching` is what Meccha watches along beside its work, its helpers too: `id` (for `unwatch`), `name`, `camera` (true for the person's camera), `for` (the names of what is waited for), `company` (it makes remarks), `unseen` (why it cannot be seen just now, or null), `to` (the server small pictures go to when that is not on the person's own network, else null: show it), `tokens_a_minute` (what it costs, rounded up to a thousand). `camera` has `on` (show a sign as long as this is true), `allowed` (they opened it in this session) and `asked` (they asked for it by voice: light the button up, their click opens it); it is null while the camera is switched off in the settings: show no button then. `needs` is one number: everything that waits for the person anywhere, the open `ask`s of this session and what its mission and all others left for them, each once. `recording` is what Meccha films now, its helpers too: `name`, `to` (the file) and `goes_on` (it does not end with the reply); `[]` when it films nothing. Whoever shows the session shows it as long as it lasts. `interrupt` ends it, and the film is finished. |
| `{"type":"ask", …}` | Needs the person. The turn waits. |
| `{"type":"ask_closed","id":"a1","why":"answered\|away\|stopped\|autonomy"}` | No longer needed. `autonomy`: the person switched on full autonomy (or, for a question of the agent's, bypass); that is no yes, the call was judged again and the question is the agent's. |
| `{"type":"output","id":"c1","markdown":"…","data":{…},"done":false}` | What a command says, see below. |
| `{"type":"progress","tool_use_id":"…","tail":["…"]}` | Last lines of a running command, or what a running `LookUp` is at (each search and each page it opens, the newest last); with `id` in place of `tool_use_id` for the person's own `!command`, at most 5 a second. |
| `{"type":"reading","read":12000,"of":15600}` | The model has said nothing yet to what it was sent. `read` of `of` tokens are read; both null where the server does not tell. Comes once with null as a turn's first request goes out, then as often as the server tells, also between the steps. Over with the first word, thought or call; `read` equal to `of` means that it is read and the model thinks. |
| `{"type":"looking","id":"look_…","why":"request\|part\|version\|error","what":"…","lines":["…"],"over":false}` | Meccha looks something up by itself, beside the work: what for (`what`), and the last five things it searched for or opened, the newest last. Comes again with the same `id` whenever a line is new; `over` with the last. What a `LookUp` of the agent is at comes as `progress`. |
| `{"type":"agent","id":"…","parent_id":"…","kind":"start\|activity\|end", …}` | Helpers: type, description, model, what it does now, tokens, summary, duration. |
| `{"type":"helper","agent_id":"…","whole":{…}}` | The answer to a `watch`: what is known of that helper (`prompt`, `status` and what `agents` has) and `messages`, all that was said, as `sessions show --json --whole` gives them. While it works also `writing`, the blocks of the reply it is writing. `whole` null and an `error` when there is no such helper. |
| `{"type":"helper","agent_id":"…","event":{…}}` | What comes after that, each thing once: the same `stream_event`, `assistant`, `user`, `system` and `progress` lines the session has for itself. A `user` one has `said` in its `message` as `messages` do: the words of whoever spoke to it, empty when nobody did, and `steer`. How it ends is in its `agent` line. |
| `{"type":"word","id":"…","at":"…","from":null,"to":["…"],"all":false,"first":false,"text":"…"}` | An agent at work wrote to another one (`Tell`). `from` and `to` are ids of helpers, as in `agents`, null for the session itself; `id` is the call it was written with. `all`: to everybody around it. `first`: its own view of a question they share, which the others read once each has given one. It is told when it is written, not when it is read. All of a session: `get` with `words`. |
| `{"type":"word","id":"…","from":null,"unread_by":["…"]}` | That one ended before it read this. |
| `{"type":"job","task_id":"…","text":"…","from":0,"to":920,"size":920,"status":"running"}` | What a watched background command printed: first the end of what is there, then every whole line that comes, `from` where the one before ended. The last has another `status`. `error` when there is no such command. |
| `{"type":"view","source":"computer\|browser\|step","tool_use_id":"…","agent_id":null,"in_call":null,"path":"…","width":0,"height":0,"pointer":[x,y],"click":{"x":0,"y":0},"what":"Click “Save”","app":"Mail","window":7,"wait":null,"screen":null}` | What Meccha sees of the screen or page, as a picture file of the session, with where it acts, in pixels of the picture. An act without a new picture has `path` null. `click` is there when it pressed a button at `pointer`. `app` and `window` are where it works; `window` is only handed back, in `show_window`. `wait` while it waits for the person: `pause`, until they pause, or `window`, until they have left this window. `screen` is `own` when it works on a screen of its own, which the person does not see: then there is no `window` to show. What is not known is null. `source` is `step` for the picture any other step brought (a file it read, one it made, one of a connector); it comes after the step's result as often as before it. For a helper, `agent_id` is the helper and `in_call` the step of the session itself that it all comes from. |
| `{"type":"web","id":"web_…","kind":"search\|page","state":"…","tool_use_id":"…","agent_id":null,"in_call":null, …}` | A search or a page that is read, as it goes on, see below. |
| `{"type":"dictation","id":"d1","event":{…}}` | What is heard, see below. |
| `{"type":"talk","id":"t1","event":{…}}` | What happens in voice mode, see below. |
| `{"type":"draft","text":"…"}` | Put this in the message box (a rewound prompt). |

### `web`

Every search and every page Meccha reads by itself has an `id`, and a line for
each thing that happens to it. Several go on at once. `tool_use_id` is the step
it belongs to (a `LookUp` has many), null where Meccha looks something up on its
own; `agent_id` and `in_call` are as in `view`. Nothing in Meccha waits for
these lines. Titles, results and pages are the web's words: show them as text,
never run or load anything they name.

| `kind` | `state` | With |
| --- | --- | --- |
| `search` | `asked` | `query` as it is asked |
| `search` | `found` | `place` that answered and its `results` that are new, `[{"title","url","text"}]` |
| `search` | `picture` | `path`, `width`, `height`, `place`: the search page as Meccha's own browser has it open. Comes only where a page is really open, also after `done` |
| `search` | `done` | `results` as the model gets them, in their order; null when they are those of an earlier search |
| `page` | `opening` | `url`, and in `wanted` what is looked for in it, or `""` |
| `page` | `read` | `title`, `at` (the address it was in the end) and `page`: a file of the session, `{"url","title","parts":[{"text","taken"}]}`, all the text that was got from the page, with `taken` true for the parts the model was given. It is text and no picture of the page |
| `page` | `done` | |
| both | `failed` | `note`: why, in a line |

`query`, `url` and `wanted` are in every line of their `id`. A step that is
stopped says nothing more: what is still open then is over with its result.

### `context` in `state`

```json
{"used":38000,"window":200000,"compacts_at":160000,"answer":32000,"compacted":0,
 "parts":[{"name":"messages","tokens":9000,"count":14},{"name":"own","tokens":6000}]}
```

All are tokens, estimated. Past `compacts_at` the older part of the conversation
is summed up; `compacted` says how often it was. `answer` is kept free for the
reply. The `parts` add up to `used`: `messages`, `tool_results`, `pictures`,
`memory`, `tools`, `servers` (tools of connected servers), `skills` and `own` (how
Meccha works), each with its `count` except `own`. An empty part is left out.

### `ask`

```json
{"type":"ask","id":"a1","kind":"permission","agent":null,"tool":"Bash","tool_use_id":"…",
 "input":{"command":"git push origin main"},"title":"Run a command",
 "warnings":["Pushes to a remote repository"],"said":"Publish the fix","reason":"…",
 "always":"Yes, and don't ask again for this exact command"}
```

- `permission`: `choice` is `allow`, `always` (only when `always` is not null) or
  `deny`, each with an optional `note`; `stop` denies and ends the turn. The words
  are those of the terminal's dialog, from the same code.
- `parts` `[{"warning":0,"text":"git push origin main"}]`: the parts of the command,
  script or message a warning speaks of, by its place in `warnings`, letter for
  letter as they stand in `input`; a warning may have several. A warning about the
  whole has none, and without any `parts` is absent. Keep them in sight where a
  long command is cut.
- In `input` of a `Browser` call `@page` says what the page is known for, in that
  of a `Computer` call `@desk`. Each of these is absent when it is not known:
  - `of` `{"4":"Request 39"}`: what a control stands with, by the control's key,
    only where other things there have the same name;
  - `steps` `[{"at":2,"key":"4","acts":["…"]}]`, only for a batch: the steps that do
    something that is asked about, `at` counted from 0 within the batch. One step may
    stand there twice. `key` is how the step points at the thing (`4`, `Delete April`,
    `380, 220`), and is absent where it points at nothing (a key press, a script). A
    `key` that `names` does not have is a thing whose name is not known yet, because
    an earlier step will have changed the page: claim none;
  - `sends[].what`: the text that is sent, with its line breaks, up to 100,000
    characters, and `cut` true where there is more. It is not all that may go out:
    attached files, pictures and what is written in another frame than the button's
    are not in it.
- A `permission` with `tool` `GoalUpdate` is a mission's question at its start
  whether it may send without asking each time. `warnings` name every place and
  who gets it there; `always` is null, and `deny` ("No, ask me each time") lets
  the work go on. `/mission sending off` takes a yes back, at
  once also while a turn runs; so does `/mission commands off` for commands.
- `autonomy` on a `permission`, `plan` or `question` of the agent's: what becomes of
  it when full autonomy is switched on now. `runs`: its act goes ahead. `left`: it is
  not done, for a rule, a hook or a check of data holds it, and is named in the
  `account`. `decided`: the agent decides it. `waits`, or absent: it stays open.
  A mode can change that: then the same `ask` comes again under its `id` with the new
  value and takes the place of the one before. A `permission` or `plan` that said `waits`
  when full autonomy began to count stays open until it is answered, also when it began
  to count by a mode (a plan was open and the person picked `bypassPermissions`).
- `plan`: the same with the plan as `text` (`ExitPlanMode`).
- Both also carry `agent_id` (the helper that asks), and `allow` and `deny`, the
  words of those two answers. In `input` characters that would not be seen are
  written out (`⟨U+202E⟩`).
- `about` `mouse` on a `permission`: Meccha asks for the one mouse and keyboard
  they share, for this one act: `app` is the program it is for (may be empty),
  `reason` the act in words. The answers are `allow` and `deny` ("Not now"). A
  call with a `warning` has no `about`: it is to be read whole.
- `question`: `questions` `[{header, question, options:[{label, description}], multi}]`;
  the answer is `{"answers":[{"labels":["…"],"other":"…"}]}`, or `choice` `deny`
  (closed without an answer) or `stop`. `other` false: there is no answer of one's
  own; `secret` true: what is typed is a key and is not shown.
- `about` `polish` on a `question`: a clearer wording of a message, before it is
  sent (`/polish preview`): `polished` and, as it was typed, `original`. Its three
  options send it, give it back as a `draft` to edit, or send what was typed. After
  a `draft` the next message goes out as it is. Closed, the message comes back.
- What a command lets one choose is a `question` too, with what stands above the
  list as `text`. An option has `current` true when it is the one in use, and
  `input` `{placeholder, secret}` when it takes a text (`other`).
- An option with `closes` true only leaves things as they are ("Leave it", "Open
  without it", "Never mind"): closing the ask (`deny`) comes to the same, so a
  window needs one way out, not two. A question of the model never has one.
- `text` on any `ask` is Markdown: a plan as it was written, everything else so
  that it shows what is there.
- `input`: something is to be typed, by `prompt`: a key a command needs, or a line
  a program waits for: one that the Terminal tool hands over (`tool` `Terminal`,
  its screen as `text`), or a command of the person's own after `!` (`tool` null,
  the end of its output as `text`). The answer is `{"type":"answer","id":"…","text":"…"}`; for a
  program also `"keys":["ctrl+c"]` instead, named as the Terminal tool names them.
  `choice` `deny` closes it with nothing typed, `stop` ends the turn as well; a
  command after `!` ends with both. The program may ask again with an `ask` of its
  own, and when it goes on by itself the open one closes (`ask_closed`, `stopped`).
- `secret` true on an `input`: show dots. It is true when the program names a
  password or does not show what is typed, and also when that cannot be told (on
  Windows, any program that reads key by key, as Git Bash does). What is typed goes to the program or into
  the settings and nowhere else: it is in no event, session file, log, error
  message or request to the model. A line that is no JSON is never quoted back.
- An answer to an unknown or closed id changes nothing. Only an `answer` line
  answers: never a message, never a timeout that means yes.

### `dictation`

One at a time in a session, also while a turn runs. The words go to nobody: put them
into the message box. `event` is what `meccha voice --json` prints:

| `event` | Meaning |
| --- | --- |
| `state`: `state` | `preparing`, `listening` and `speech` (the microphone is open), `finishing` (it is closed, the last words are worked out) |
| `text`: `settled`, `changing`, `text` | Everything heard so far. `changing` may still be another word |
| `levels`: `levels` | How loud it was, 0 to 1, one for every 20 ms since the last one; 20 lines a second. None when the waveform is off |
| `notice`: `kind`, `message` | Something about the microphone (`Silent`, `TooQuiet`, `Clipping`, `MicrophoneChanged`, `SoundLost`, and in `talk` `LoudspeakerUnknown`: it is not known what this computer plays, so a film is heard as speech), `Loading`: the speech model is not in memory yet, and what is said meanwhile is kept, or `Silence`: it stops after a minute in which nobody speaks. `kind` null: that is over |
| `final`: `text`, `doubts`, `send` | The end. `doubts` `[[from, to]]` are words it was unsure of, counted as in JavaScript. `send` true: the person wants it sent at once; leave it when a command stands in the box |
| `cancelled`: `text` | The end; `text` is what was heard, to bring back |
| `needs_model`: `offer` | The end: the speech model is missing. The command `/voice` asks for it; while it loads there are `progress` events (`done`, `total`), with `id` null |
| `error`: `kind`, `message`, `fix`, `text` | The end; `text` is what was heard before. `busy`: one is running already |

The microphone closes with `stop`, `cancel` and the end of the session.

### `talk`

Voice mode: the same session, spoken. What the person says is a message of theirs,
what Meccha writes is said aloud sentence by sentence while it is being written,
and everything else on this page goes on as ever, so they can write a message, look
at a file or answer on the screen at any moment. One at a time in a session, and
not beside a `dictate`: there is one microphone.

| `event` | Meaning |
| --- | --- |
| `state`: `state` | `preparing`, `listening`, `hearing` (the person speaks), `thinking` (a turn runs), `speaking`, `muted` (the microphone is closed). In every other state but `preparing` it is open with `hands` `free`. With the first state after `preparing` a short sound says that it listens |
| `text`: `text` | What the person is saying now, as far as it was heard; it may still change. Empty once it is over |
| `levels`: `levels`, `voice` | How loud the microphone was, as in `dictation`, and how loud Meccha's own voice is; 20 lines a second. None when the waveform is off |
| `said`: `message`, `text` | They have finished. It goes on as the message with the id `message`, with its `turn`, `holding` and `steered` like one that was written |
| `speaks`: `n`, `text` | This sentence begins to sound. The same `n` again: it was held, and goes on from about there |
| `spoken`: `n`, `heard` | It is over; `heard` below 1: it was cut off or is held there |
| `question`: `ask`, `say`, `aloud` | An `ask` is put in words. `aloud` true: it can be answered by speaking. False: only the screen answers it |
| `heard`: `ask`, `text`, `means` | What was said to it: `answer`, `allow` (this once), `deny`, or `unclear`, which changes nothing |
| `notice`: `kind`, `message` | As in `dictation`, and `NoVoice`: this computer has no voice that can speak; the answers are on the screen |
| `deaf`: `why`, `message` | Nothing the microphone hears counts now, and `message` says so in a few words: `why` is `speaks` (Meccha speaks itself, and could not find out within two seconds what that sounds like here) or `plays` (this computer plays something). `why` null: it counts again; a `message` is there when the last words were lost and are to be said again |
| `needs_model`: `offer` | The end: the speech model is missing, as in `dictation` |
| `error`: `kind`, `message`, `fix`, `text` | The end; `text` is what was heard and not sent |
| `ended` | The end, by `stop` or with the session. Also the answer to a `stop` for one that is over already |

- They can speak while Meccha does. It knows its own voice sample by sample, works
  out what the room makes of it, and takes that away. When somebody else is left, it
  falls silent in the middle of the word (`spoken` with `heard` below 1). Where it is
  not sure yet, its voice becomes quieter for a moment and it listens again; nothing is
  sent for that. What it learned of the room stays for the next conversation with the
  same microphone (`voice-room` in the settings folder: numbers, nothing that was said).
  A message or
  an answer ends what it was saying, and the model is told how far that was heard;
  "mhm", or nothing at all, and it goes on (`speaks` with the same `n`). After being
  wrong three times it listens only when it is silent (`deaf`), until it has spoken
  for a minute more. A yes said over its voice allows nothing.
- Who goes on within four seconds of their last word may only have stopped to think:
  the model is told so with that message, with both parts as one.
- While this computer plays anything else, and half a second after, nothing that is
  heard becomes text, a message, a yes or a "stop". What the person was saying when it
  began is thrown away whole, for half a request may be the opposite of it. Then they
  interrupt by `hush`, by `interrupt` or by a `user` line.
- "Stop" ends the turn like `interrupt`. "Quiet" silences the voice and the work goes
  on; it speaks again when they speak to it.
- A question of the agent's own is answered by speaking; one with choices on the
  screen where it is not known what the computer plays. A password, what a command
  asks, a mission that is to send by itself and the person's mouse are answered on
  the screen; only a "no" can be said there. In full autonomy nothing is asked,
  aloud neither.
- What allows something can be allowed by speaking, once and never for good, if
  Meccha could say it in whole: the file, the short command, the message and who gets
  it. A longer or joined command, what a press on a page buys or deletes, and a tool
  Meccha does not know are for the screen. A "yes" counts when all of this is true,
  else it is `unclear` and Meccha says what is missing:
  - The question was said to its end, and the words began after it, not later than
    45 seconds. Questions are put one at a time.
  - They are a plain "yes", "go ahead", "do it". "Okay" and "mhm" are none.
  - What has a warning (it deletes, sends, publishes, leaves the project) needs the
    words that Meccha names: "To allow it, say: push it."
  - It is known that the computer played nothing while they were said. Where it is not (a
    Mac without the permission to hear what it plays, which gives silence), the
    screen answers. Known means: the question itself was heard in what it plays.
  A "no" or "stop" that is heard counts from anybody. What cannot be told apart:
  another person in the room, and a loudspeaker of another device. Somebody who
  cannot rule that out answers on the screen.
- The microphone is open only while the mode is on, and closes with `mute`, `stop`
  and the session. The sound stays on this computer.

### `output`

```json
{"type":"output","id":"c1","markdown":"## Memory\n\nKept on this machine.\n\n","done":false}
{"type":"output","id":"c1","markdown":"","data":{"kind":"memory","items":[…]},"done":false}
{"type":"output","id":"c1","markdown":"","done":true,"ok":true}
```

- A command sends several lines. Their `markdown`, joined in the order they come,
  is its result: headings, sentences, lists, tables, and code or what a program
  printed in fences, for a proportional font. No colours, nothing drawn or padded,
  no keys of the terminal.
- The last line has `done` true and `ok`, false when the command failed. A command
  that starts a turn (`/review`, a skill) ends with its own line all the same.
- `data` comes at most once: the facts behind the text, by `kind`, for a program
  that lays them out itself. A command with nothing to show sends none, and says so
  in `markdown`.
- `actions` in `data`, `[{"label":"Forget","line":"/memory forget 1a2b3c"}]`, stand
  beside the row they are about: what the terminal does there by a key. Send `line`
  as a `command`. A field that ends in a space (`change`, `answer`, `reply`, `ask`)
  is the beginning of a line that the typed text ends.
- An id in such a line belongs to the thing as it was: when that has changed, the
  command fails and changes nothing.

| `kind` | From | Facts |
| --- | --- | --- |
| `help` | `/help`, `/help all`, `/help NAME` | `commands` as `get` gives them; for one, only that, and its `other_names` |
| `models` | `/model` | `current`, `models` |
| `permissions` | `/permissions` | `mode`, `modes`, `rules`, `approved_most` |
| `config` | `/config [word]` | `settings`: name, section, value, `from`, about |
| `provider` | `/provider now` | protocol, endpoint, model and the rest of it, never a key; `from` |
| `memory` | `/memory` | `items`: id, section, text, about, path, `change` |
| `memory_graph` | `/memory graph`, `/memory graph all`, `/memory graph chat`, `/memory brain ID` | What is remembered, to be drawn: `scope` (`folder`, `all`, `chat`, `brain`), `nodes`, `links`, `folders`, `do`. See below |
| `memory_brains` | `/memory brain` | `brains`: id, name, goal, closed, `stays` (in its folder), `home` (that folder), open (in this chat), `entries`, `ends` (still open), `holds`, `doubtful`, updated |
| `memory_entry` | `/memory read ID`, `/memory brain ID read E4` | One entry whole: `whole`, `before` (what it said until when), `sources`, `learned` (session, at, event), `doubtful` |
| `memory_changed` | every `/memory` command that changes something | `said`: what was done, in one sentence that can be spoken; `ids`; `undo`: the line that takes it back, or null |
| `memory_clear` | `/memory clear` | What clearing would take, and nothing is changed: `all`, `here` (what belongs to the open folder) with `entries`, `notes`, `brains`, `skills`, `short`, `chats`, `folders`; `chat` (`short`, or null without a chat); `brains` (id, name, `entries`, `here`); `stays` (`text`, and `what` where it only holds for one kind); `left` (`what`, `name`, `why`); `running` |
| `memory_cleared` | `/memory clear now WHAT… [here]` | WHAT: `all`, `long`, `entries`, `notes`, `brains`, `brain:ID`, `skills`, `short`, `chat`. `what`, `here`, `said`, `gone` (by kind), `left` (`later: true`: a chat that begins afresh when its turn is over), `running`. There is no undo. An unknown word deletes nothing. The event `{"type":"memory_cleared","what":[…]}` follows, in other sessions at their next turn |
| `memory_sort` | `/memory sort` | `ids` of what the person said for this folder that is about themselves, with one action that lets them hold everywhere. Nothing is moved by looking |
| `memory_tidy` | `/memory tidy` | What was drawn together: `kept` (said by the person and remembered now), `same` (made one), `against` (pairs that disagree), `rows` (summed up), `compared`. It asks a model and takes a while |
| `memory_index`, `memory_open` | `/memory index`, `/memory open` | `parts`, as they load; `questions`, `dead_ends`, `decisions`, `claims`, `conflicts`, how many `proposals` wait |
| `memory_search`, `memory_credit` | `/memory search WORDS`, `/memory credit` | `words`, `found`; `entries` |
| `memory_inbox` | `/memory inbox` | `proposals` of helpers. None is kept by itself: only when the person says so (`/memory accept ID` or `all`; `/memory leave ID` sets one aside), or the agent, which names each one it takes. `/memory consolidate` begins a turn for that |
| `skill_proposal` | `/evolve` | `name`, `path` |
| `reload` | `/reload` | `new`, `changed`, `gone`: names, commands and skills with their `/`; `waits` (what of the folder needs the person's trust first), `notes`; how many `skills`, `commands`, `plugins` there are |
| `rules` | `/rules` | `rules`: number, text |
| `mcp`, `hooks`, `skills`, `agents` | the command of that name | `servers` with their `tool_names`; `hooks`, and as a `list`: event, matcher, what runs and `from` which file; `skills`, with how one that Meccha made stands as `made`, and as `servers` the tool servers it made; `agents` |
| `plugins` | `/plugins [search …]` | `title`, `plugins`: name, fact, about |
| `status`, `context`, `usage` | `/status`, `/context`, `/cost` | session, model, server, mode, folder; `used`, `window` and its parts; tokens |
| `doctor` | `/doctor` | `checks`: name, said, ok; `warnings` |
| `tasks`, `todos` | `/tasks`, `/todos` | `background`, `tasks`; `todos` |
| `subagents`, `subagent` | `/subagents [id]` | `subagents`; the one |
| `mission`, `missions` | `/mission status`, `/mission` with only background ones | goal, status, phase, criteria with their proof, next, blockers, decisions, questions, held, charter, `sends` as in `state`; `missions` |
| `decisions`, `held` | `/mission decisions`, `/mission held` | `decisions`; `held` |
| `mission_settings` | `/mission config` | how long questions wait, how many advisers, their models |
| `org`, `journal` | `/org`, `/org journal` | `org`, `tasks`, `lines`; `path`, `text` |
| `inbox` | `/inbox`, `/inbox history` | `items` of every mission, `missions`; with `history` also `threads`, `agents`, `unverified` |
| `thread`, `talk` | `/inbox t7`, `/inbox who` | `messages`, `open`, `reply`; `people` |
| `catchup`, `digest` | `/catchup`, `/digest` | `changed`, `timeline`; `needs_you`, `review`, `at_risk` |
| `rewind`, `checkpoints` | `/rewind`, `/checkpoints` | `points`: id, prompt, time, changes, files; `prompts` |
| `restored` | `/undo`, `/rewind …` | `files`: path, state |
| `diff` | `/diff …` | `files`: path, state, lines `added` and `removed`; the diffs are in the text |
| `sessions`, `resumed` | `/sessions`, `/resume`; `/resume ID` | `sessions`; `session_id`, `title`, `messages`, `path` |
| `security`, `secrets`, `audit` | `/security …` | `facts`, `sources`, `hosts`, `restricted`; names only; `events`, `intact` |
| `browser`, `notify`, `polish`, `appearance`, `voice`, `swarm` | the command of that name (`/voice settings`) | the settings and what else they can be |
| `name`, `compact` | `/rename …`; `/compact` | `title`; `messages` that were summed up, `used`, `window` |
| `transcript`, `export` | the command of that name | `title`, how many `messages`, `path` |
| `copy`, `plain` | `/copy …`, `/polish plain` | `text`, and the code `blocks` of the answer; `text` |
| `workflow` | `/workflow` | `steps`: command, about, `line` |
| `shell` | `!command` | `command`, `exit_code`, `saved` |

Lines that stand for what a page or a picker does, beside those `/help all` lists:

- `/permissions allow RULE`, `/permissions remove RULE`, `/permissions MODE`
- `/config set SETTING VALUE`
- `/config set browser-sign-ins keep-none` for always, `/browser private` for this
  session
- `/memory add WORDS` (`add everywhere WORDS`), `read ID`, `change ID WORDS`,
  `forget ID …` (or words of it), `reach ID … everywhere|folder`, `link ID ID`,
  `unlink ID ID`, `join ID ID WORDS`, `keep ID` (of this chat, for good), `sort`,
  `tidy`, `apart ID`, `undo`, `accept|leave ID` (or `all`)
- `/memory brain ID` with `open`, `close`, `here` (it stays in the folder it was
  begun in), `everywhere` (that ends), `rename NAME`, `add WORDS`, `read E4`,
  `change E4 WORDS`, `state E4 refuted: why`, `strike E4`, `restore E4`,
  `link E4 E2 rests on: why`, `unlink E4 E2`, `same E4 E2` (E2 goes into E4), `apart E4`; `/memory brain begin NAME: goal`
- `/rewind POINT all|conversation|code|diff` (without the last word it asks)
- `/inbox settle ID ANSWER`, or `approve`, `always`, `deny`, `resume`: anything
  that waits, in this session, another one or a background mission. A yes to a
  held action does not carry it out: it begins a turn, in which the agent looks
  again and does it if it still is what was approved, or asks anew
- `/voice set microphone|language|send|waveform|voice|speed VALUE`

## `memory_graph`

A node: `id`; `kind` (`asked`, `told`, `fact`, `note`, `learned`, `decision`,
`question`, `dead_end`, `conflict`, `research`, `method`, `skill`; of a chat
`rule`, `chat_fact`, `to_self`, `failed`, `summary`; of a brain any word; and
`source`, `chat`, `folder` for a place that several entries share); `text`, and
`more: true` when `memory_entry` has more of it; `about`; `reach` (`everywhere`,
`folder`, `chat`, `brain`); `folder`, a key of `folders`; `trust` (`person`: their
own words, `own`: Meccha noted it, `outside`: from a page or file); `created`,
`updated`, `used`, `used_at`; `doubtful`: why it should be looked at; `learned`;
`before`; `can`: what may be done to it. A field that has nothing to say is left
out. In a brain also `state` (`open`, `under test`, `holds`, `refuted`,
`dormant`), `why`, `by`, `seen_in`, `unchecked` (a helper's, and nobody has looked at
it), `gone` for one that was struck, and `into`: the id of the one it stands in now.
`drawn` lists what went into a node, each with `text`, `at`, `seen_in` and `how`
(`same`, or `earlier`: the person said it otherwise before) and `on`, when it went in.

A link: `from`, `to`, `kind`, `why`. Each stands for something that is so:
`derived`, `mentions`, `source`, `chat`, `folder`, `replaces`, `contradicts`,
`linked` (by the person); in a brain the words it was linked with. Only `similar`
is a guess from words alike, at most three for one node; draw it otherwise.

`do` has the command of each act, once for all nodes: `"forget": "/memory forget
{id}"`. Fill in `{id}`, `{to}` and `{words}`. `move` in `can` means `everywhere` and
`folder`. The answer is made without a model and may be asked for during a turn.
