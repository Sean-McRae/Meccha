<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg" />
    <img src="assets/logo.svg" alt="The Meccha logo" width="112" />
  </picture>
</p>

<h1 align="center">Meccha</h1>

<p align="center">
  Tell it what you want done. It does the work on your computer, with the model you choose.
</p>

<p align="center">
  <a href="https://github.com/Sean-McRae/Meccha/releases/latest"><strong>Download</strong></a> ·
  <a href="#first-five-minutes">First five minutes</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="CHANGELOG.md">What is new</a>
</p>

Meccha is an agent that works in your files, your terminal, a web browser and
your desktop programs, and asks before it does something you may not want. It
comes as a desktop app and as a program for the terminal, for Windows, macOS
and Linux, and runs with a model on your own computer or a service on the web.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/desktop-dark.png" />
  <img src="assets/desktop-light.png" alt="The desktop app: a chat in which Meccha found and fixed a mistake with dates, and the list of chats beside it" />
</picture>

## Install

### Desktop app

Take the file for your computer from the
[latest release](https://github.com/Sean-McRae/Meccha/releases/latest):

| System | File | Then |
| --- | --- | --- |
| Windows 10 and 11 | `Meccha-<version>-win-x64.exe` | Open it |
| macOS | `Meccha-<version>-mac-x64.dmg` | Drag Meccha into Applications |
| Linux | `Meccha-<version>-linux-x86_64.AppImage` | Make it executable and open it |

The installers are not signed yet, so Windows and macOS ask before they open
one the first time. [Install](docs/install.md#desktop-app) says what to press.

### Terminal

Take the `meccha-<version>-…` archive for your system from the same page,
unpack it, and put `meccha` in a folder on your `PATH`. On Linux and macOS:

```bash
tar -xzf meccha-*.tar.gz
mkdir -p ~/.local/bin && cp meccha-*/meccha ~/.local/bin/
meccha --version
```

Later, `meccha update` fetches the newest version.
[Which archive is mine?](docs/install.md#terminal) ·
[Build from source](docs/install.md#build-from-source)

The macOS files of a release can appear some hours after the others. Until
then, the [release before it](https://github.com/Sean-McRae/Meccha/releases)
has them.

## First five minutes

1. **Connect a model.** The app asks at its first start. In the terminal, type
   `meccha`, then `/provider`. You need one of these:
   - a model on your own computer, in a program such as Ollama or LM Studio;
   - a key from a service such as Anthropic, OpenAI or OpenRouter.
2. **Open a folder**: a project, a report, a pile of files to sort. In the
   terminal, start `meccha` inside it.
3. **Say what you want** in your own words:

   ```text
   why do the tests fail? fix it
   compare these three offers and write me a one-page summary
   fill in the form on this page with the data from people.xlsx
   ```

4. **Answer when it asks.** Meccha reads freely and asks before a command that
   changes something; in the terminal also before each change to a file, until
   you press `Shift+Tab`. It shows the whole command or change first.
5. **Change your mind.** `/undo` takes back the last file change, and `Esc`
   stops the work at any time.

If something does not work, `meccha doctor --full` checks the connection, the
model and the tools.

<p align="center">
  <img src="assets/mascot.png" alt="The Meccha fox, who greets you in every new chat" width="96" />
</p>

<p align="center">
  <img src="assets/terminal.svg" alt="The terminal: Meccha searches the code, shows its change as a diff, runs the tests and says what was wrong" width="820" />
</p>

## What it can do

- **Work on files and code.** Read, search, edit with diffs, run commands and
  tests, and review its own changes. PDFs, notebooks, pictures, office
  documents and 3D files can be read too.
- **Use the web.** Search without an extra key, open pages, fill in forms and
  download, in [a real browser](docs/computer-and-browser.md) that you can watch.
- **Use your programs.** Click, type and read in desktop windows, with
  [a pointer of its own](docs/computer-and-browser.md#the-desktop) where the
  system allows it.
- **Look before it makes.** When a request rests on something real, it finds
  that first and [compares the result with it](docs/tools.md#looking-first-comparing-and-keeping-what-worked).
- **Go on for hours or days.** [Missions](docs/missions.md) keep a goal, check
  each claim against evidence, and survive a crash or a lost connection.
- **Split up the work.** [Agents](docs/agents.md) take parts of a task, as many
  at once as your model can serve.
- **Listen.** [Voice](docs/terminal.md#voice) turns speech into text on your
  own computer.
- **Remember.** What you told it and what worked is [kept as plain files](docs/sessions.md#memory)
  you can read, change and delete.
- **Be extended.** [Plugins, skills](docs/plugins-and-skills.md),
  [hooks and MCP servers](docs/hooks-and-mcp.md), and
  [JSON in and out](docs/scripting.md) for scripts.

## What it may do, and what leaves your computer

You choose how much Meccha does without asking, from "ask first" to "full
access", and can set rules for single commands, files and sites. A folder you
have not trusted cannot bring its own settings or programs into play. Values of
secrets in `.env` files are hidden from the model.
[Permissions](docs/permissions.md) has the details, and what this does not
protect against.

There are no accounts, no telemetry and no advertising. Settings, chats and
memory stay on your computer. What you write, and what Meccha reads for it,
goes to the model you connected; with a model on your own computer it stays
there. Searches go to the search services.

## Read on

| You want to | Page |
| --- | --- |
| connect a model by hand | [Connect a model](docs/providers.md) |
| find your way in the app | [Desktop app](docs/desktop-app.md) |
| know the keys and commands | [The terminal](docs/terminal.md), [Commands](docs/commands.md) |
| change how it behaves | [Settings](docs/settings.md), [Permissions](docs/permissions.md) |
| solve a problem | [Troubleshooting](docs/troubleshooting.md) |
| understand or change Meccha itself | [How it is built](docs/design/README.md) |

Everything else is in the [documentation](docs/README.md).

## Known limits

- **How good the work is depends on the model.** Small local models need
  smaller steps and make more mistakes.
- **Windows** has no sandbox for commands yet; Meccha asks instead.
- **macOS** builds are tested by machines, not by hand. Using desktop programs
  is least proven there.
- **Linux with Wayland:** desktop programs are worked by the names of their
  controls only, or with your own mouse.
- **Real-time games** in the browser are still played badly.

The [full list](docs/troubleshooting.md#known-limits) is longer.

## Help and security

[Report a problem or an idea](https://github.com/Sean-McRae/Meccha/issues/new/choose).
Please report security holes [in private](SECURITY.md).

## License

Meccha is licensed under [Apache-2.0](LICENSE). The licenses of what it is
built with are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
