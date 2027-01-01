# Troubleshooting

## Find out what is wrong

```bash
meccha doctor --full     # connection, model, a test answer, a test tool call, MCP servers
meccha doctor --model    # what Meccha knows about the model, and from where
```

`/doctor` does the same in a session and `/status` shows where things stand. Neither shows a key.

| What you see | What helps |
| --- | --- |
| No model is connected | `/provider`, or [Connect a model](providers.md) |
| The server refuses the key (401 or 403) | A key goes only to the server it was set for. Set it again with `/provider`, or name its variable with `--api-key-env` |
| `Connection lost · retrying` | Meccha waits for the server and goes on by itself; `Esc` stops it. For a local model, look whether its program still runs |
| The model forgets early or stops in the middle | The context window Meccha assumes may be larger than the server gives. Set the real one with `meccha config set-provider --context-window N` |
| A script's run did not do something | With `-p`, whatever needs a yes is refused and named after the answer; see [Scripting](scripting.md#what-it-may-do) |
| A folder's hooks, servers or agents do nothing | [Trust the folder](permissions.md#trust-untrusted-content-and-secrets) with `meccha trust` |
| Windows or macOS will not open the app | The installers are not signed; [Install](install.md#desktop-app) says what to press |
| `meccha update` finds no build for your computer | The files of a release appear one after another. Try again later, or `meccha update --source` |
| Colors are hard to read | `/appearance`, or `MECCHA_THEME=light` or `dark` |

Nothing here helps? [Open an issue](https://github.com/Sean-McRae/Meccha/issues/new/choose) with the output of `meccha version` and `meccha doctor`. For a security hole, see [SECURITY.md](../SECURITY.md) instead.

## Known limits

### By system

- **Windows:** there is no sandbox yet. `sandbox` mode is not offered, and commands ask as in the other modes.
- **macOS:** the builds are tested by machines only, not by hand, and the Apple Silicon one is built without being started. Working with programs is new there and the least proven part. Listening to a program may never begin: look for the system's question whether Meccha may record sound, or start Meccha again.
- **Linux with X11:** Meccha's own pointer is not drawn on the desktop. The app still shows in which program it is at work.
- **Linux with Wayland:** controls work by name only, the rest with your own mouse. Working beside you is not proven.

### Browser and desktop

- A page that redraws itself several times a second can win against the browser: a text may not go in, or a press is not made. Look at the field after typing.
- In desktop lists that change all the time, a press is often held back because the row has moved. Pausing or filtering the list first helps.
- Real games in the browser are still played badly.
- In a game, a button that looks just like the target and comes up in the moment of a click can still be pressed.
- Several agents can work in one page at once, each with its own keys, but a page has one mouse and one place for the keyboard: they drag and write in turns, and two cannot hover at once. The same key pressed by two is one key for the page. Their pointers in the window differ by color, without names, and are not drawn while one of them plays.
- When several agents want to play in one window of a desktop program, the newest order takes the hands. The one that has to give way is told.

### Models and context

- How full the context is, is estimated from the length of the text, not counted with the model's own tokenizer.
- How many tools load at the start depends on the context window; `meccha doctor --model` shows which. The rest are listed in `ToolSearch` and load in one step.
- The switch to a fallback model happens once in a turn, after the first model's retries failed.
- Tools of your own are added through [MCP](hooks-and-mcp.md#mcp-servers) or [plugins](plugins-and-skills.md); there is no programming interface for them.

Other limits stand with their subject: [voice](terminal.md#voice), [plugins](plugins-and-skills.md#plugins), [skills](plugins-and-skills.md#skills), [hooks](hooks-and-mcp.md#hooks), [MCP](hooks-and-mcp.md#mcp-servers), [undo](sessions.md#sessions), [prices](providers.md#prices).
