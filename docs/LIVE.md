# A live session over a pipe

`meccha live` is one whole interactive session without a terminal: everything
the terminal can do, for a program that draws it itself (the desktop app). One
process per open chat. Both ways one JSON object per line, UTF-8. Unknown
types and fields are ignored, so either side may be newer. It takes the options
of an interactive session (`--cwd`, `--resume ID`, `--model`, `--effort`,
`--permission-mode`, `--allowed-tools`, `--add-dir`, `--name`). It ends when its
input closes: it stops what runs, saves the session and leaves. When it cannot
begin (no such folder or session) it says why on its error stream and leaves
with code 1, without a `ready`.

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
| `{"type":"set","mode":"acceptEdits","model":"…","effort":"high"}` | Change what is given. Answered by `state`. Counts at once, also in a turn. |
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
| `{"type":"output","id":"c1","text":"…","done":false}` | What a command prints, with ANSI colours (the 16 named ones), 100 columns wide. With `done:true`: `ok`, and `needs_terminal:true` when the command is a full-screen page with no other form. |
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
- What a command lets one choose (`/permissions`, `/model`, `/rewind`) is a
  `question` too, with what stands above the list as `text`. An option has
  `current` true when it is the one in use, and `input` `{placeholder, secret}`
  when it takes a text (`other`).
- An answer to an unknown or closed id changes nothing. Only an `answer` line
  answers: never a message, never a timeout that means yes.
