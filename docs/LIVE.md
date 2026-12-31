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
| `{"type":"user","id":"m1","text":"…","files":["C:\\a.png"],"when":"now"}` | A message. Nothing runs: a turn begins. A turn runs: `now` (default) steers it as typing in the terminal does; `next` waits for its end. |
| `{"type":"unqueue","id":"m1"}` | Take back a message or command that waits. Answered by `queue`. |
| `{"type":"interrupt"}` | Stop the turn (Esc). The session stays. |
| `{"type":"answer","id":"a1","choice":"allow"}` | The answer to an `ask`, see below. |
| `{"type":"command","id":"c1","line":"/memory"}` | A slash command, `!shell command` or `#lesson`, as typed in the terminal. |
| `{"type":"set","mode":"acceptEdits","model":"…","effort":"high"}` | Change what is given. `null` for `model` or `effort` is the default again. Answered by `state`. Counts at once, also in a turn. |
| `{"type":"get","id":"g1","what":"commands"}` | `commands`, `state`, `models`, `agent` (with `agent_id`: that helper's own transcript). Answered by `{"type":"got","id":"g1","what":"…","value":…}`, or `error` in place of `value`. |
| `{"type":"stop","task_id":"…"}` | Stop one background command or helper. |
| `{"type":"presence","focused":true}` | The window has, or lost, the focus: for the away rules. Any message, command, answer or change says as well that somebody is there. |

## From Meccha

Every event of `--output-format stream-json` with partial messages (README,
"Headless"), where `result` ends a turn and not the process, and:

| Line | Meaning |
| --- | --- |
| `{"type":"ready","protocol":1,"version":"…","session_id":"…"}` | First line. |
| `{"type":"turn","id":"m1"}` | The turn for that message or command began (`id` null: Meccha began it itself, `why` says for what). Exactly one `result` ends it, with the `subtype` `interrupted` when it was stopped, or `not_sent` when the message never reached the model (a `draft` gives it back). |
| `{"type":"steered","id":"m1"}` | The running turn took that message in. |
| `{"type":"queue","ids":["m2"]}` | Messages and commands that wait. After an `interrupt` the messages stay until the person writes again. |
| `{"type":"state", …}` | On any change, at most 5 a second: `mode`, `modes` (those possible here), `model`, `effort`, `context` `{used, window}`, `todos`, `tasks` (background commands: id, command, status, tail), `agents`, `mission` (goal, criteria with their state, phase, next, blockers) or null, `title`, `trust`. |
| `{"type":"ask", …}` | Needs the person. The turn waits. |
| `{"type":"ask_closed","id":"a1","why":"answered\|away\|stopped"}` | No longer needed. |
| `{"type":"output","id":"c1","markdown":"…","data":{…},"done":false}` | What a command says, see below. |
| `{"type":"progress","tool_use_id":"…","tail":["…"]}` | Last lines of a running command. |
| `{"type":"agent","id":"…","parent_id":"…","kind":"start\|activity\|end", …}` | Helpers: type, description, model, what it does now, tokens, summary, duration. |
| `{"type":"view","source":"computer\|browser","tool_use_id":"…","path":"…","width":0,"height":0,"pointer":[x,y],"what":"Click “Save”"}` | What Meccha sees of the screen or page, as a picture file of the session, with where it acts, in pixels of the picture. An act without a new picture has `path` null. |
| `{"type":"draft","text":"…"}` | Put this in the message box (a rewound prompt). |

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
- `plan`: the same with the plan as `text` (`ExitPlanMode`).
- Both also carry `agent_id` (the helper that asks), and `allow` and `deny`, the
  words of those two answers. In `input` characters that would not be seen are
  written out (`⟨U+202E⟩`).
- `question`: `questions` `[{header, question, options:[{label, description}], multi}]`;
  the answer is `{"answers":[{"labels":["…"],"other":"…"}]}`, or `choice` `deny`
  (closed without an answer) or `stop`. `other` false: there is no answer of one's
  own; `secret` true: what is typed is a key and is not shown.
- What a command lets one choose is a `question` too, with what stands above the
  list as `text`. An option has `current` true when it is the one in use, and
  `input` `{placeholder, secret}` when it takes a text (`other`).
- `input`: something is to be typed, by `prompt`: a key a command needs, or a line
  a program waits for that the Terminal tool hands over (`tool` `Terminal`, its
  screen as `text`). The answer is `{"type":"answer","id":"…","text":"…"}`; for a
  program also `"keys":["ctrl+c"]` instead, named as the Terminal tool names them.
  `choice` `deny` closes it with nothing typed, `stop` ends the turn as well. The
  program may ask again with an `ask` of its own.
- `secret` true on an `input`: show dots. What is typed goes to the program or into
  the settings and nowhere else: it is in no event, session file, log, error
  message or request to the model. A line that is no JSON is never quoted back.
- An answer to an unknown or closed id changes nothing. Only an `answer` line
  answers: never a message, never a timeout that means yes.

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
| `help` | `/help`, `/help all` | `commands` as `get` gives them |
| `models` | `/model` | `current`, `models` |
| `permissions` | `/permissions` | `mode`, `modes`, `rules`, `approved_most` |
| `config` | `/config [word]` | `settings`: name, section, value, `from`, about |
| `memory` | `/memory` | `items`: id, section, text, about, path, `change` |
| `rules` | `/rules` | `rules`: number, text |
| `mcp`, `hooks`, `skills`, `agents` | the command of that name | `servers`, `hooks`, `skills`, `agents` |
| `plugins` | `/plugins [search …]` | `title`, `plugins`: name, fact, about |
| `status`, `context`, `usage` | `/status`, `/context`, `/cost` | session, model, server, mode, folder; `used`, `window` and its parts; tokens |
| `doctor` | `/doctor` | `checks`: name, said, ok; `warnings` |
| `tasks`, `todos` | `/tasks`, `/todos` | `background`, `tasks`; `todos` |
| `subagents`, `subagent` | `/subagents [id]` | `subagents`; the one |
| `mission`, `missions` | `/mission status`, `/mission` with only background ones | goal, status, phase, criteria with their proof, next, blockers, decisions, questions, held, charter; `missions` |
| `decisions`, `held` | `/mission decisions`, `/mission held` | `decisions`; `held` |
| `org` | `/org` | `org`, `tasks`, `lines` |
| `inbox` | `/inbox`, `/inbox history` | `items` of every mission, `missions`; with `history` also `threads`, `agents`, `unverified` |
| `thread`, `talk` | `/inbox t7`, `/inbox who` | `messages`, `open`, `reply`; `people` |
| `catchup`, `digest` | `/catchup`, `/digest` | `changed`, `timeline`; `needs_you`, `review`, `at_risk` |
| `rewind`, `checkpoints` | `/rewind`, `/checkpoints` | `points`: id, prompt, time, changes, files; `prompts` |
| `restored` | `/undo`, `/rewind …` | `files`: path, state |
| `diff` | `/diff …` | `files`: path, state, lines `added` and `removed`; the diffs are in the text |
| `sessions`, `resumed` | `/sessions`, `/resume`; `/resume ID` | `sessions`; `session_id`, `title`, `messages`, `path` |
| `security`, `secrets`, `audit` | `/security …` | `facts`, `sources`, `hosts`, `restricted`; names only; `events`, `intact` |
| `browser`, `notify`, `polish`, `appearance`, `voice`, `swarm` | the command of that name (`/voice settings`) | the settings and what else they can be |
| `shell` | `!command` | `command`, `exit_code`, `saved` |

Lines that stand for what a page or a picker does, beside those `/help all` lists:

- `/permissions allow RULE`, `/permissions remove RULE`, `/permissions MODE`
- `/config set SETTING VALUE`
- `/memory read|forget|move ID`, `/memory change ID WORDS`, `/memory undo`
- `/rewind POINT all|conversation|code|diff` (without the last word it asks)
- `/inbox settle ID ANSWER`, or `approve`, `always`, `deny`, `resume`: anything
  that waits, in this session, another one or a background mission
- `/voice set microphone|language|send|waveform VALUE`
