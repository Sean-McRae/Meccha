# Meccha Desktop: how the code fits together

The app is a window around the real `meccha` binary. Every open chat is one
`meccha live` process (contract: `../docs/LIVE.md`): the main process starts it
at the first message or command and keeps it, the window shows it. No
framework, no bundler: the renderer is ES modules and CSS files the browser
loads as they are.

```
main.js, main/        Electron main process: window, CLI processes, files, updates
preload.js            the bridge: every call the window can make
updater.js            release check and download
renderer/index.html   mount points only
renderer/styles/      tokens.css → base.css → components.css → shell.css → one file per part
renderer/js/main.js   starts everything
renderer/js/state.js  what is remembered, and the functions that change it
renderer/js/bus.js    events between parts
renderer/js/actions.js  everything a person can do, with its shortcut
renderer/js/ui/       component kit: dom, icon, menu, dialog, toast, tooltip, keys
renderer/js/chat/     engine (running replies), transcript, tools, markdown, describe
renderer/js/*.js      one file per part: sidebar, topbar, palette, home, composer, panel,
                      settings, onboarding, updates, voice, aloud, talk, sessions, theme, brand
                      chat-list, chat-actions, chat-export, palette-search: helpers of the sidebar and palette
renderer/js/aloud/     reading aloud: pieces (the page as blocks, and a sentence back to its place), voices (those of the system)
renderer/sign.html    the small sign of voice mode above other programs, with js/sign.js and styles/sign.css
renderer/js/talk.js   voice mode: what the session tells of it; talk-view.js: its view over the chat, its sign above the message box
scripts/shots.js      pictures of scenes with a mock engine (scripts/mock-preload.js)
scripts/fake-live.js  speaks the contract of `meccha live` from a script, for tests and the playtest
scripts/record-live.js  leads the real program through sessions and keeps what it said, in scripts/fixtures/live
main/playtest*.js     the real app led by a script (talk, walk, measure) with a small model server
```

## The main process (`main/`)

| File | What it holds |
| --- | --- |
| `chat.js` | the live sessions, one per chat; `cli.js` finds and starts the program |
| `incognito.js` | the folders of incognito chats, each owned by a `meccha __incognito` that removes them when its pipe closes; such a chat (`chat.incognito`) is never in the saved state, and its session id stands in `ownSession`, so nothing looks for it among the saved ones |
| | Its start ahead: while the person writes, `live:ahead` starts the program unseen, and the first message takes that session over when folder, session, mode, model and effort are the same. The first content of an empty message box, whoever put it there, is told once (`typing` in docs/LIVE.md), nothing of the words with it |
| `sign.js` | the sign of voice mode while another program is in front: a window of its own that never takes the focus. `sign-preload.js` is its only bridge |
| `trust.js` | which folders the person trusted. Read from the program's own `trust.json` and never written; whoever would start something of a folder asks here first |
| `git.js` | `git` and `findRepo`. Git runs only in a trusted folder, because a repository can name programs git then starts; elsewhere the branch is read from the files |
| `gitignore.js` | what `.gitignore` files say, for folders where git is not started. No regular expressions: the patterns come from strangers |
| `shares.js` | `otherShare(path, folder)`: a path on another server. Windows signs in there as soon as it is touched, so nothing the model names is opened there |
| `paths.js` | `configDir()`: where the program keeps its files |
| `drafts.js` | a long message as a file in the person's own editor; every save comes back |
| `terminal.js` | a program that needs a terminal, opened in that of the system. The command is never part of a command line of ours |
| `security.js` | trusted folders, the security log and the check-up, asked of the program |
| `kept.js` | the pictures the program keeps with the chats, and deleting a chat for good. The program does it (`sessions pictures`, `sessions delete`), and only after a yes in the window |
| `store.js`, `files.js`, `provider.js`, `sessions.js`, `voice.js`, `updates.js`, `notify.js`, `window.js`, `menu.js` | as they are named |

`store.js` sends `store:state` when the chats cannot be written (`{ ok: false,
error }`, once per reason; it keeps trying) and when they can again (`{ ok: true }`).

## Rules

- A part exports `installX()`, builds its DOM inside its own mount point and
  touches no other part's DOM. It reads `state`, changes it through
  `state.js`, and hears about changes through `on(event)`.
- Text from a model, a file, a session or the CLI reaches the page through
  `h()` / `textContent`, never `innerHTML`. The one exception is
  `chat/markdown.js`, which escapes first. The CSP allows no inline script, no
  remote image, no network.
- Anything a person can do is an `action()`; buttons, menus, the palette and
  shortcuts call `runAction(id)`.
- Update what changed. The chat list and transcript may hold hundreds of
  entries and a reply sends up to 200 events a second: no full rebuild per
  event, no forced layout in a loop.

## Events (`bus.js`)

| Event | Payload | When |
| --- | --- | --- |
| `chats` | | the list changed: added, removed, renamed, pinned, unread, reordered |
| `chat` | chat or null | another chat is on screen (null: home) |
| `message` | `{ chatId, msg, added?, tail? }` | a message was added or its content changed; `tail`: only words were added at its end |
| `busy` | chatId | a reply started or ended in that chat |
| `finished` | `{ chatId, msg }` | a reply ended |
| `queue` | chatId | messages waiting for that chat changed |
| `trust` | chatId | `chat.untrusted` changed |
| `ask` | chatId | `chat.asks` changed: a question came, is being answered or is closed |
| `live` | chatId | `chat.live` changed (at most 5 times a second per chat) |
| `progress` | chatId | a running step said how far it is (`tool.tail`) |
| `view` | `{ chatId, msg, toolId, view }` | Meccha looked at the screen or a page; the picture is also in `tool.views` |
| `web` | `{ chatId, msg, toolId }` | A search or a page went on; it is in `tool.web`, or in `msg.web` where no step asked for it |
| `draft` | `{ chatId, text }` | put this in that chat's message box (a rewound prompt) |
| `memory-cleared` | kinds, as in docs/LIVE.md | memory was cleared, here or in another window or terminal: what shows memory reads it again |
| `workspace` | path | another folder is current |
| `aloud` | `aloud` (js/aloud.js) | reading aloud began, went on to a sentence, paused or ended |
| `talk` | `talk` (js/talk.js) | voice mode began, went on or ended |
| `talk-levels` | `{ levels, voice }` | how loud the person and Meccha's own voice are, 0 to 1 |
| `made` | chatId | the files of that chat are known, or others than before (made.js) |
| `abilities` | the folder, or nothing for all | a skill, command, plugin or tool server came or went |
| `talk-event` | `{ chatId, id, event }` | a `talk` line of docs/LIVE.md, for js/talk.js |
| `talk-failed` | `{ message, lost }` | voice mode broke off; `lost`: what was heard and not sent |
| `sessions` | | the CLI's saved sessions were read, of all folders at once, or could not be (`reading` in sessions.js) |
| `joined` | `{ chatId, before }` | a chat got messages only the program had; `before` of them stand in front |
| `mode`, `model` | | what the pickers show changed: another choice, another chat on screen, or the session changed it itself |
| `autonomy` | | full autonomy went on or off, here or for every chat; `autonomy-refused`: the session said no; `autonomy-ended` (chat id): the session ended it by itself; `autonomy-ends`: a mode that asks was chosen |
| `prefs` | `{ key, value }` | a preference changed |
| `theme` | dark? | light became dark or the reverse |
| `voice` | voice | microphone state or its line of text changed |
| `voice-levels` | voice | how loud it was: 0 to 1, one for every 20 ms since the last ones |
| `update` | update | update state changed |
| `provider` | | the model connection was changed in settings or onboarding |
| `panel` | `{ open, focus? }` | the activity panel opened, closed or should show something |
| `helper`, `job` | `{ chat, id, … }` | a line of a helper's session, or of what a background command printed |
| `look` | what | the page shows a helper or a background command (`open`), another state of it, or the chat again (`closed`) |

## Shapes

`state` is saved as `desktop-state.json` (see `defaults()` and
`DEFAULT_PREFS` in `state.js`). `state.hiddenSessions` holds ids of CLI
sessions whose chat was taken off the list here ("Removed chats" in the search
brings them back); `state.removedFolders` the folders taken
off the list, `state.places` where each chat is scrolled to; `prefs.paletteUsed` counts chosen actions,
`state.homeDrafts` keeps what was typed on each folder's home screen, and
`prefs.fullAccessExplained` that full access was explained once,
`prefs.autonomyExplained` that full autonomy was, `prefs.picturesSaid` that
the kept pictures take a lot of room.
`#home-below` is added by home.js after `#composer`. Files written by older versions load.

There is one view, and no terminal: everything the program can do is in the chat.
`state.view` is gone. `state.permissionMode`, `state.model`
and `state.effort` are those of the chat on screen (`chat.settings`), or on the
home screen the last ones chosen. `setPermissionMode()` and `setModel()` change
both and reach a running session at once.

```
chat    { id, workspace, title, sessionId, model, messages[], queue[], untrusted, pinned, pinnedAt?,
          unread, draft, draftFiles[], fromCli?, createdAt, updatedAt,
          whole?, seenAt?       all of a saved session was read; the state of its file that is known
          settings?: { mode, model, effort },   model and effort null: Meccha's own configuration
          asks[], live }                        not saved: they end with the process

messages[] holds three kinds:
user    { role: 'user', id?, text, attachments: [{ path, name, kind: image|file|folder }], at }
command { role: 'command', id, line, markdown, data, done, ok, at, endedAt? }
          `line` as typed (`/memory`, `!dir`, `#lesson`), `markdown` what it says so far;
          `data`: the same as JSON for a page of its own, or null
reply   { role: 'assistant', blocks[], done, error, stopped, status, notes[], model, why?,
          failure?: { title, detail }, denials?: [{ tool, input, reason, summary, toolUseId, decided? }],
          meta?: { durationMs, turns, usage, subtype, costUsd }, startedAt, endedAt }
          `why`: Meccha began this turn itself (a helper reported, a mission goes on)
block   { type: 'text' | 'thinking', text, live? }
        { type: 'user', id, text, attachments, at }      a message that went into the running reply
        { type: 'summary', text, at }                    Meccha summed up what stands above
        { type: 'tool', id, name, input, summary, result, startedAt, endedAt,
          status: running | ok | error | denied | stopped,
          tail?: ['last lines while it runs'],
          decision?: { choice: allow|always|deny|stop, note? }   what the person answered
          views?: [{ source: computer|browser, path, width, height, pointer: [x, y] | null, click, what,
                     app, window, wait: '' | pause | window, at }] }
          what a line leaves out (picture, app, window) is as in the one before

queue[] { id, text, attachments, when: now | next, sent }
          sent and `now`: goes into the running reply at its next step; sent and `next`: after it;
          not sent (after a stop, an error or a restart): waits for the person;
          first: goes as soon as the reply has ended; again: goes behind that one

asks[]  { id, run, kind: permission | plan | question | input, agent, tool, toolUseId, input, title, warnings[],
          said, reason, always, text, questions[], prompt, secret, at, answering }
          `about: 'mouse'` with `app` and `reason`: the line above the message box asks, no card;
          always: the words of that button, or null when there is none; text: the plan;
          questions: [{ header, question, options: [{ label, description, current?, input? }], multi, other?, secret? }];
          input: one line of text for `prompt`. `secret`: a key or password. What is typed goes
          straight to the process and stands nowhere else: not in `state`, the transcript, a
          log or a file, so the field that takes it forgets it once it is sent

live    { status: none | starting | ready | closed, full, mode, modes[], model, effort,
          context: { used, window } | null, todos[], tasks: [{ id, command, status, tail[] }],
          agents: [{ id, parentId, type, description, model, doing, tokens, summary, durationMs,
                     running, startedAt }],
          mission: { goal, criteria[], phase, next, blockers[] } | null, trust,
          needs: what waits for the person anywhere, this chat's own questions too }
          status `closed`: nothing runs, the next message continues it, nobody has to know;
          full: false when the Meccha program is older and has no `live`: no asks, no commands
```

## Shared actions

Core: `chat.new`, `chat.stop`. Each owner adds
its own with exactly these ids, which other parts call:

| Id | Owner | Keys |
| --- | --- | --- |
| `sidebar.toggle` | sidebar | mod+b |
| `chat.search`, `palette.open` | palette | mod+k |
| `chat.rename`, `chat.pin`, `chat.delete`, `chat.export`, `chat.next`, `chat.previous` | sidebar | |
| `folder.open` | sidebar | mod+o |
| `shortcuts.show` | palette | mod+slash |
| `composer.focus`, `composer.attach`, `composer.voice`, `mode.pick`, `model.pick` | composer | composer.voice: mod+shift+m |
| `talk.start`, `talk.mute`, `talk.end` | talk | talk.start: mod+shift+j |
| `composer.earlier`, `composer.editor` | composer | mod+r, mod+shift+e |
| `panel.toggle`, `panel.show` (argument: section) | panel | mod+j |
| `needs.show`, `mission.show`, `changes.show`, `team.show`, `context.show` (argument: tab), `rewind.show`, `help.show` | forms | needs.show: mod+shift+n |
| `ask.focus` | composer | mod+shift+a |
| `window.close` | main.js | |
| `chat.find` | find (js/chat/find.js) | mod+f |
| `settings.open` (arguments: page id, setting to show) | settings | mod+comma |
| `update.next`, `setup.open` | settings | |
| `folder.trust` | transcript | |

## Every command has a form (`command-forms.js`)

One table says what each command and subcommand of the Meccha program is in
this window: `screen` (a settings page, `page#setting`), `panel` (a section of
the activity panel), `menu` (an action's id), `turn` (goes to the model) or
`reply` (runs in the chat). `formOf('/memory search tests')` gives the form,
its target, the words to find it by and the `rest` of the line; `null` for the
person's own commands and skills. `scripts/parity.test.js` reads the program's own lists and fails
when a command has no form, a form has no command, or a target is missing.

## Forms (`forms/`)

What a command answers with rows and buttons opens as a dialog with a few
tabs. `pages.js` holds what they are (words and command lines only), `form.js`
draws them, `run.js` runs a line in the chat's own session without an entry in
the conversation, `facts.js` finds the rows in any `data` (`actions`: lines to
run) and `rows.js` draws them, also in the conversation. `rewind.js` and
`start-mission.js` are forms of their own.

A program that needs a whole terminal (`needsTerminal` in `composer/lines.js`,
or what it says without one) is offered in the person's own.

## Memory (`memory.js`, `memory/`)

`talk.js` runs the `/memory` commands and reads their facts, `model.js` turns
those into nodes and links and says what may be done with each (`can` and `do`
come from the program; the view invents no command). `stage.js` is the picture:
camera, names, pointer and keys; `draw.js` paints it on the graphics card and
`layout.js` (in a worker for many) finds the places. It draws only while something
changes. `list.js` is the same as a table, `card.js` one entry, `fresh.js` what
came by itself since yesterday. `clear.js` is the dialog "Clear memory" (action
`memory.clear`) and `clear-words.js` what it says: the program counts, deletes
and names what stays. `scripts/memory-graph.js` is the stand-in for
pictures and tests; `meccha`'s own form is in docs/LIVE.md.

## Settings that come out of the program (`settings/session.js`)

Memory, rules, plugins, hooks, the way of working and most of security are not
read out of files: `runLine('/memory')` runs a command in a live session that
belongs to no chat (one per folder, closed with the dialog) and gives back
`{ ok, markdown, data, error }`. `facts(res, 'memory')` are the facts of that
kind; their `actions` are lines to run. Where a command has no `data`, its words
are shown as they are. `inChat` asks the session of the chat on screen, for what
only that one knows. What the program asks on the way (install this? trust
that?) is a dialog of `settings/ask.js`: only a press on an answer answers it.
`scripts/mock-answers.js` holds what the pictures show; `fixtures.test.js` lets
it show only facts the program gives.

`settings/config.js` draws what `/config` names: a page takes the settings it
wants and changes one with `put(one, label)`. The Computer page takes the
settings `own-cursor` (on, off) and `shared-mouse` (ask me, when I am idle,
never) of the section Computer, and says so when the program has neither.

## The logo (`logo.js`) and the fox (`brand.js`, `fox.js`)

`logoMark(size)` is the logo, in the colours of the theme: the product itself, in
the sidebar and under About. `npm run brand` makes the app icon and the installer
art from the same drawing, and `brand/logo*.svg` for use elsewhere. The fox is the
mascot: it greets on New chat, works, listens and speaks.


`brand.js` draws it, `fox.js` moves it. A reply has one `workingFox()`: it goes
from line to line, and `does('think' | 'use' | 'listen' | 'wait' | 'done')` changes
the movement from wherever its parts are. `sittingFox()` is on New chat and the
first screen. It moves transform and opacity only, and stops out of sight, with
reduced motion, and while the window is hidden or minimised (`away` in
`window:state`; the page itself is never throttled). `scripts/scenes/brand.js` has
every state in frames, `scripts/scenes/fox.js` holds it to the rest.

## How full the window is (`composer/context-ring.js`)

The ring at the message box shows `state.context`: `used` and `window`, and with
a newer program `parts` (`[{ name, tokens, count }]`, each token in one part),
`compacts_at`, `answer` and `compacted` (`{ times, last }`). `contextFacts(chat)` in
`activity.js` makes rows of it; what is missing is left out. The last one is kept
as `chat.context`, for a chat that is opened again before its session runs.

## Full autonomy (`autonomy.js`)

Meccha asks nothing. While it is on, the pickers show Full access (`shownMode` in
`state.js`). The session is only told `autonomy`, never another mode: it keeps the
one that was chosen, which counts again when it is off. A mode that asks, sent to
a session, ends its full autonomy there, so one is sent only when the person picks
it; Plan only and “Refuse, don’t ask” hold it back. A session that ends it by
itself says so (`autonomy-ended`), and it does not come back with the next start.
Switching it on settles what is open, as `ask.autonomy` says (`runs`, `left`,
`decided`). `agreeToAutonomy` names these each time, also when it was explained
before, and keeps the lines true while they are read. When a mode changes it, the
same ask comes again under its `id`; its place and what was typed into it stay. An ask without the field, or
with `waits`, stays open and is not named. The sign is in the
top bar and at the message box. For every chat it is the setting `autonomy` of `/config` (kept as
`computer.autonomy`, which `autonomyGet` reads before any session runs). For one
chat it is `chat.settings.autonomy` (`full`, `ask` or null: as for every chat),
sent as `{"type":"set","autonomy":…}`: the first line a new process reads, and at
once to one that runs. What the window shows is what the session answers in
`state.autonomy`, for it may refuse. `result.account` (`did`, `decided`, `left`)
is listed under the reply (`chat/account.js`).

## The files Meccha made (`main/made.js`, `made.js`, `files-view.js`, `chat/file-names.js`)

Nothing is recorded: the chat knows when Meccha worked and which paths it spoke of, and the
disk knows when a file came into being. `files:made` walks the folder for what was made in those
times (only folders that changed since are looked into; a new folder with more than 40 files is
one row), `files:find` says where the names in a reply lead, `files:read` what is in one file.
Videos, sound and PDFs reach the page through `meccha-media://`, an address for that one file.

## Who works for a chat (`crew.js`, `look.js`, `look-view.js`)

`crew.js` counts and words it: at the message box, under a running reply, in the
sidebar (`crewOfChat(chatId)`), nothing when nobody works. The order of helpers comes from
`helpersOf` in `activity.js`: each under the one that started it, what failed first.
`look.js` holds what is looked at in place of the chat. A helper's session is a chat
of its own (`pageChat()`), written by the engine as every other and never saved, so the
transcript, find and pictures work in it; it follows by `watch` while the session runs
and is read from the files after. `look-view.js` draws the bar above it and the page of
a background command. `prefs.openThoughts` shows thoughts without a click, in every chat.

What Meccha and its helpers write to each other comes in `word` lines, and all that was
written before from the session's files (`readHelpers`, with the helpers themselves).
It is `chat.words` and not stored here: the program has it. A word names an agent by its
id; what it is called comes from the helpers the chat lists, in `chat/words.js` alone.
`words-view.js` shows it as one conversation, looked at like a helper (`look('words')`):
one line in the panel and one under the reply lead there. In a session, the messages an
agent writes and reads are steps like any other, in find and in the export too.

`chat/basis.js` shows what a result rests on (`rests_on` of a `result`, and of a saved
answer), and nothing where the program does not say it. “Say it simpler” sends an ordinary
message (`simplerWords` in `chat/describe.js`); an answer that is short and plain has no such button.

An answer that says only "OK", or the same as the one before it, is not shown
(`isEcho` in `chat/describe.js`): Meccha has the model look at its work once more.

## The engine (`chat/engine.js`)

| Call | What it does |
| --- | --- |
| `send(text, { chatId, attachments, when })` | A message. While a reply runs, `when: 'now'` (default) goes into it, `'next'` waits for its end. A text that begins with `/name` or `!` is a command, unless `plain: true` or something is attached. → `{ ok, chatId, queued?, command? }` or `{ error }` |
| `command(line, { chatId })` | A command, also `#lesson`. → the same |
| `answer(chatId, askId, answer)` | permission and plan: `{ choice, note? }`; question: `{ answers: [{ labels[], other? }] }`, or `{ choice: 'deny' }` to close it without an answer; input: `{ text }`, or `{ choice: 'deny' }`. → `{ ok }` or `{ error }` |
| `stop(chatId)` | Ends the turn; the session stays |
| `stopTask(chatId, taskId)` | One background command or helper |
| `watch(chat, { agent, task, on })`, `tell(chatId, agent, text)` | Follow a helper or a background command, say something to a helper that works |
| `get(chatId, what, { agent, task, before, cwd })` | `commands`, `state`, `models`, `agent`, `agents`, `output` (of `task`, the part before `before`) → `{ ok, data }`. `commands` also works without a chat (`null` with `cwd`) |
| `unqueue(chatId, id)`, `sendQueued(chatId, id)` | Take back a message that waits (gives it back), send one now |
| `interruptWith(chatId, id)` | End the reply and begin the next one with this waiting message. All that waits is taken back from the session first, then it is told to stop; when the turn has ended the message goes, and with its `turn` the others, in their order. `send` with `when: 'first'` does the same with a new one |
| `endByForce(chatId)` | A step does not stop: its process ends. Offered 4 s after a stop (`msg.slow`) |
| `isRunning`, `runningChats`, `queued` | as before |

## The bridge (`window.meccha`, preload.js)

Calls return promises. Unless noted they answer `{ ok: true, … }` or
`{ ok: false, error: 'one sentence for the person' }`, and never throw for
something that can happen in normal use.

| Call | Takes → gives |
| --- | --- |
| `initial` | `{ platform, prefs }`, known before the first paint |
| `info()` | `{ appVersion, cliVersion, platform, arch, binary, binaryFound, home, cwd, isPackaged, userName, userData, sandbox, accessibility }`; `sandbox` is null when it cannot be known |
| `windowTheme({ theme, dark })` | window buttons, background and native theme follow |
| `onWindowState` | `{ fullscreen, maximized, focused }` |
| `onStoreState` | `{ ok, error? }`: the chats could not be saved, or can be again |
| `draftEdit({ text })`, `draftDone({ id })` | opens a file with the text in the person's editor → `{ ok, id }`; ends that → `{ ok, text }`, the text saved last (null: unknown id). `onDraftSaved({ id, text })` at every save |
| `terminalOpen({ command, cwd })` | runs a command in the person's own terminal, only after their click |
| `onWake`, `onAccessibility(enabled)` | the computer woke up; a screen reader came or went |
| `onMenu` | `{ id }`: an action chosen in the macOS menu |
| `notify({ title, body, chatId, test })` | a system notification (`test`: also while the window is in front); `onNotifyClick({ chatId })` |
| `setBusy({ running })` | taskbar or dock shows that work is going on |
| `pickFiles()` | paths, `[]` when cancelled; `pickFolder()` → path or null |
| `saveImage({ bytes, type })` | a pasted picture → `{ ok, path, name }` |
| `saveText({ text, name })` | asks where → `{ ok, path }`, `{ ok: false, cancelled: true }` |
| `searchFiles({ cwd, query, limit })` | `{ ok, files: [{ rel, path, kind }] }`, best first, ignored files left out |
| `thumbnail({ path, size })` | `{ ok, dataUrl }` for pictures |
| `picture({ path })` | `{ ok, type, bytes }`: a picture as it is; the page makes the small copies |
| `copyPicture({ path })` | `{ ok }`: the picture is in the clipboard |
| `webPage({ path })` | `{ ok, page: { parts: [{ text, taken }] } }`: the text of a page Meccha read, only from the files the program writes for it |
| `openFile({ path })` | opens in the usual program; programs and scripts are shown in their folder, never run |
| `gitInfo({ cwd })` | `{ ok, repo, branch, changed }` |
| `providerGet()` | `{ ok, configured, protocol, baseUrl, model, smallModel, auth, hasKey, keyEnv, configPath }`; never the key itself |
| `autonomyGet()` | `{ ok, autonomy }`: `full` or `ask`, what the configuration says for every chat |
| `providerSet({ protocol, baseUrl, model, smallModel, auth, apiKey, apiKeyEnv })` | given fields only |
| `providerTest(draft?)`, `modelsList(draft?)` | an unsaved draft (same fields as `providerSet`) is tried without saving it |
| → | `{ ok, model, ms, checks: [{ name, ok, detail }], error }` |
| → | `{ ok, current, models: [{ id }] }` from the server |
| `skillsList(cwd)`, `agentsList(cwd)` | `{ ok, items: [{ name, description, builtin }] }` |
| `connectorsList(cwd)` | `{ ok, items: [{ name, status: connected|error|off, tools, detail }], configPath }` |
| `openConfig({ which })` | opens `config` or `mcp` in the editor |
| `liveOpen({ chat, cwd, sessionId, mode, model, effort })` | starts the chat's process, or does nothing when it runs. → `{ ok, run, full }`; `run` names this process |
| `liveSend({ …the same, id, text, files, when })`, `liveCommand({ …, id, line })` | open it when needed. Failures: `{ error, failure?: { title, detail, action } }` |
| `liveAnswer({ chat, run, id, choice, note, answers, text })` | only to the process that asked, only while it asks |
| `liveTakeBack({ chat, ids })` | `{ ok, free, taken }`: the waiting messages the session has no more, and those it has begun with or takes in. Neither: it did not answer in time |
| `liveUnqueue({ chat, id })`, `liveInterrupt({ chat })`, `liveSet({ chat, mode, model, effort })`, `liveStopTask({ chat, id })`, `liveClose({ chat, force })` | `{ ok }` or `{ error }` |
| `liveShowWindow({ chat, window })` | brings a window forward that Meccha works in: a line `{"type":"show_window","id","window"}`, answered by a `got`. Only a click of the person calls it |
| `liveRefresh({ cwd?, except? })` | what a session reads at its start has changed: idle ones begin anew with their next message, busy ones when they are done. `except`: the session that made the change |
| `sessionsList({ folders, since })` | `{ ok, n, sessions, names }`: every saved session. `since` is the `n` of the answer the page has: then `part: true`, `sessions` only those that are new or changed, and `gone` their ids. The program reads each file whole for a list, so only folders are read again in which something was written |
| `folderTrusted()`, `folderRevoke(dir)` | `{ ok, folders: [{ folder, at }] }`, `{ ok, error? }`: out of `meccha trust` |
| `auditLog({ lines })` | `{ ok, events: [{ ts, kind, subject, target, detail }], whole, problem }`, newest first; `whole` is null when nobody could check |
| `checkUp({ cwd, full })` | `meccha doctor` as `{ ok, server, model, chat, tools, connectors, counts, warnings }`; `full` also asks the model something |
| `liveTalk({ chat, cwd, …, talk, do, hands })` | voice mode in the session of that chat, `talk` in docs/LIVE.md. `talk` is its id, `do` start (starts the session too), stop, mute, unmute, hush, press or release |
| `talkSign({ on, state, title, words, muted, speaks, levels, voice, dark, calm })` | what stands on the sign above other programs; `onTalkAct(word)`: which of its buttons was pressed (mute, unmute, press, release, hush, stop, show) |
| `liveGet({ chat, cwd, what, agent })` | `{ ok, data }` |
| `onLiveEvent({ chat, run, events })` | lines of `docs/LIVE.md`, those of one frame together |
| `onLiveStderr({ chat, run, line })`, `onLiveClosed({ chat, run, why, code, signal, error })` | why: idle, stopped, crash |
| `storeAside()` | where a damaged file of chats was set aside, or an empty string; answers once |
| `voiceDownloadCancel()` | stops the download of the speech model |
| `storeSaveNow(state)` | synchronous, only while the window closes |

`voiceStart({ id, chat, cwd, sessionId, mode, model, effort })` lets the session of
that chat listen (`dictate` in docs/LIVE.md), or the one that is started ahead for
it; without a folder or a model the program listens by itself. `levels` in its
answer says whether it tells how loud it is.

The rest (sessions, trust, updates) is as it was.

## Looking at it

`npm run shots -- --only=NAME[,NAME*] --theme=light,dark --size=1320x860 --out=DIR`
draws scenes from `scripts/scenes/*.js` with the mock engine, in seconds, and
fails on console errors. Each part keeps its scenes in its own file there.

## What the real program says

The stand-in may say nothing the real `meccha live` does not. When the program
changes, record it again and mend what then fails:

    node scripts/record-live.js <meccha program> [session names]
    node --test scripts/fixtures.test.js

The recorder leads the program through the sessions in `SESSIONS`, with the
model of the playtest, in folders of its own, and takes out paths, ids, times
and what belongs to this computer. The test then plays every recording into the
engine, leads the stand-in through the same sessions, and compares both what
happens and the fields of each line.

`npm run playtest` with `MECCHA_BIN=<meccha program>` leads the whole app with
that program; `--part=talk`, `walk`, `measure` or `long` runs one part. `measure`
puts into `report.json` (`numbers`) the time from Enter to the first sign of
work, to the model and from its first word to the screen, how long a long chat
takes to open, and the memory before and after it. From Enter to the first sign
of work, and from the first word to the screen, it fails above 80 ms (half of
the messages) or 300 ms (any of them): `LIMIT` in `main/playtest-measure.js`.
`long` opens a chat of 2,000 messages (`MECCHA_PLAYTEST_MESSAGES`), scrolls it,
writes, copies and searches in it, and fails when memory grows, a frame takes
too long or a place stays empty.

`jump` sends waiting messages at once: past a command, a helper, an open question,
a step that does not stop and a program that ended, and at every moment around
the end of a step; with the stand-in also what goes on after the answer.

`first` (run with `--part=first` only) starts with nothing saved and an empty
home folder, and goes from the welcome to the first permission.

The transcript builds only what is near the screen. Every other message is an
empty element of the height it had or is likely to have, and what is far away
goes back to that once scrolling rests. Whoever needs all of a chat reads the
messages themselves (find works their text out, copy writes them down) and builds
the one it wants with `page.fill()`; nothing may count on a message being in the
page.
