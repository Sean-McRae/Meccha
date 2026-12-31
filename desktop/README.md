# Meccha Desktop

Meccha in a window of its own, for Windows, macOS and Linux. No WSL needed.

The app is a window around the real `meccha` program, not a second product. It uses the same configuration (`~/.config/meccha`, on Windows `%APPDATA%\meccha`), the same saved chats, the same skills and the same permissions.

## What is in it

- **Chat.** Replies as prose, tables and highlighted code, written live. Work shows as one quiet line that opens into its steps: commands with their output, changes as diffs, searches with their hits. Several chats can work at the same time, in the same folder or in others.
- **Commands.** Everything the program can do is in the chat: `/` lists the commands and skills, `!` runs one for the shell, `#` notes a lesson. Their answers stand in the chat.
- **Activity** (Ctrl+J). The plan, the changed files with their diffs, the commands and the sources of the chat on screen, and who works for it: every helper with what it does right now, and every background command. A click opens a helper's whole session, live, with its thoughts and steps, to follow, talk to or stop; or all a command printed, to search and copy.
- **Search** (Ctrl+K) over chats and commands, and find in the open chat (Ctrl+F).
- **Settings** (Ctrl+,). Look, model connection, permissions, voice, skills, helpers and connectors, shortcuts, updates. The first start asks for a model and a folder and tests the connection before it saves it.
- **The message box.** `@` names a file, `/` picks a command or a skill, files and pictures can be attached, dropped or pasted. A message written while Meccha works goes into the work at its next step, or waits for its end if you say so.

On macOS the shortcuts use Cmd. Ctrl+/ lists them all.

## Permissions

The button in the message box says what Meccha may do without asking: **Ask first**, **Accept edits**, **Sandbox**, **Plan only**, **Refuse, don't ask** and **Full access**. Each chat has its own choice, and it can change while Meccha works.

Meccha asks in the chat before an action that needs a yes, with the whole command or change, and waits for your answer: once, always for exactly this, or no. When the window is not in front, a notification says that it waits. There is no sandbox on Windows; that choice then works like Accept edits.

**Full autonomy**, in the same menu and under Settings > Computer, lets Meccha work from start to finish and ask nothing: it changes files and runs commands, uses programs and the browser, and also sends, buys, shares and deletes there. It is on for one chat or for every chat, the top of the window and the message box show it, and one click there turns it off. Then the mode chosen before is back. A question that is open when you turn it on is settled with it, and Meccha says beforehand how. Meccha's own settings are not changed in it. At its end a reply lists what was done without asking and what was left for you. Full access covers programs and the browser too.

A folder that is new to Meccha is not trusted yet: its settings, skills, helpers and connectors stay off until you press **Trust folder**.

## Voice

Ctrl+Shift+M, or the microphone in the message box. Words land at the cursor while you speak; Enter keeps them for you to send, Esc takes them away. The first use offers the speech model with its size and source. Speech becomes text on this computer, unless your own configuration names a voice server.

## Where things are kept

Chats and preferences are in the app's own folder (Settings, About and updates, shows where). Deleting a chat in the app leaves the copy that `meccha` keeps for `/resume`.

## Updates

The update button in the sidebar footer checks the latest GitHub release (at startup and when clicked), downloads the installer for this system with a progress bar, and then offers **Restart to update**:

- Windows: runs the NSIS installer silently; it installs and starts the new version.
- macOS: replaces the app bundle from the downloaded zip and reopens it (the app must be in a writable place such as `/Applications`).
- Linux AppImage: replaces the running AppImage file and starts it. Linux tar.gz build: unpacks the new version under the app's userData `versions/` folder and starts it.

The bundled CLI is part of the app, so one update brings both up to date. The app also checks the bundled CLI version and downloads the release CLI binary if it is older, so chats always run the latest `meccha`. Asset downloads use the release's browser download URL and ask GitHub for `application/octet-stream`, then check the expected size, so API JSON metadata can never be saved as an installer. On Windows the installer is checked (PE header and size) and started through a small `.cmd` script in a `cmd.exe` process after the app quits. The script file is used because Node escapes quotes in a `cmd.exe` argument with backslashes, which `cmd` does not understand, and an inline script failed without running the installer. The installer gets `/S --updated --force-run`, so the silent install replaces the old files and starts the new app again. `MECCHA_UPDATE_URL` points the check at a mirror or fork that answers like GitHub's `releases/latest`, with each asset's `digest` (`sha256:…`): a file without one is not run; `GITHUB_TOKEN` lifts GitHub's rate limit.

## Run from source

Requires Node 22+ and a built `meccha` binary.

```bash
# from the repository root
cargo build --release -p meccha
mkdir -p desktop/vendor && cp target/release/meccha desktop/vendor/meccha   # meccha.exe on Windows
cd desktop
npm ci
npm start
```

`MECCHA_BIN=/path/to/meccha` overrides the binary. Without `MECCHA_BIN`, the app checks `resources/bin/meccha` (packaged), then `desktop/vendor/meccha`, then `meccha` on `PATH`.

## Package

```bash
cd desktop
npm ci
npm run dist          # installers for the current platform in desktop/dist/
```

`extraResources` puts `desktop/vendor/meccha` into the app's resources. Outputs: `Meccha-<version>-linux-x86_64.AppImage` and `Meccha-<version>-linux-x64.tar.gz`, `Meccha-<version>-win-x64.exe` (NSIS) and `.zip`, `Meccha-<version>-mac-x64.dmg` and `.zip`. CI builds all three in `.github/workflows/desktop.yml` on every `v*` tag and uploads them to the GitHub release beside the CLI binaries.

## Tests

```bash
cd desktop
npm test            # the parts that need no window
npm run shots       # pictures of every screen with a stand-in for the CLI, in shots-out/
npm run playtest    # the real window and the real CLI against a scripted model, in playtest-out/
```

`npm run shots -- --only=home,chat --theme=dark --size=900x700` takes some of them; `--part=1/4` splits a full run over several processes. Console errors fail the run.

The playtest needs no model and touches none of your chats: it has its own folders, configuration and a small model server that answers from a script. It writes, stops and continues replies, answers what Meccha asks, runs two chats at once, tests connections, opens saved chats and downloads an update from a local server, and writes pictures and `report.json`. `npm run playtest -- --real-model` uses the configured model. Headless Linux needs `xvfb-run`.

## Layout

| Place | What it holds |
| --- | --- |
| `main.js`, `main/` | The main process: window, chats, saved chats, connection, voice, files, updates, playtest |
| `preload.js` | The only bridge to the page (`window.meccha`) |
| `updater.js` | Finding, downloading and starting a new version |
| `renderer/` | The page: plain ES modules and CSS, no build step |
| `scripts/` | Tests, pictures and their scenes, icons, fonts |
| `DESIGN.md` | How it looks and speaks, and why |
| `ARCHITECTURE.md` | How the parts talk to each other |
