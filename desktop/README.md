# Meccha Desktop

The Meccha CLI in a desktop window. It runs natively on Windows, macOS and Linux — no WSL needed.

The app is a window around the real `meccha` binary, not a second product:

- **Chat** — an OpenWebUI-style conversation that runs `meccha -p --output-format stream-json --include-partial-messages` in the selected folder and continues each chat with `-r <session-id>`. Streaming text, thinking blocks, tool cards with their input and result, copy buttons, token/time/cost counts, and live notices (retries, compaction, subagents).
- **Terminal** — the unchanged interactive TUI in a real PTY (xterm.js + node-pty), with the same keys, pickers, dialogs, subagent panel and commands. It starts in the permission mode selected in the top bar.

Both views share the workspace folder, the same config (`~/.config/meccha`, `%APPDATA%\meccha`), the same sessions and the same permissions. Nothing of the CLI is reimplemented; if a feature exists in the CLI, it exists here.

## Permissions

The **Permissions** picker in the top bar sets the mode for Chat and for new Terminal sessions: Default, Accept edits, Sandbox, Plan only, Don't ask, and **Bypass (full access)**.

- Chat runs in print mode, so it cannot show approval dialogs. A mode that would ask instead records the denied actions under the reply; use Terminal when you want to approve each action.
- Bypass runs every tool without asking in both views. When it is selected the picker turns amber and a "Full access: nothing asks" badge shows. Changing the mode while Terminal is running adds a note to its toolbar; press **Restart** to start it in the new mode.
- A folder that Meccha has not been trusted in shows the CLI's trust screen in Terminal, and a "Trust folder" banner in Chat that runs `meccha trust` for that folder.

## Sessions

Chats are saved locally (in the app's userData folder). The sidebar also lists the saved CLI sessions for the open folder — from Chat, Terminal, `meccha -p` or `meccha` anywhere. Click one to load its full history into Chat and continue it in the same session.

## Voice

The microphone works in both views:

- **Chat** — the 🎤 button in the composer (or **Ctrl+Shift+M**) opens the microphone. Live words land at the cursor; **Enter** finishes and leaves the text for you to send, **Esc** cancels and restores the input. The first use offers the speech model with its size, licence, source and folder; the download shows progress. Recognized words stay in Chat and are never sent until you press Enter.
- **Terminal** — the **Voice** toolbar button runs `/voice` (or sends Ctrl+T once voice is ready). The CLI's own `/voice`, `/voice settings` and Ctrl+T keys work unchanged. If Chat turns voice on, an already-open Terminal picks it up on the next Ctrl+T.
- Speech is recognized on this computer by the bundled CLI; no sound leaves it unless `voice.server` is set in your own config. Linux/WSL use PulseAudio/PipeWire, macOS uses Core Audio, and Windows uses WinMM waveIn (which reaches WASAPI microphones).

## Copy and paste

On Windows and Linux (where the application menu is removed so Ctrl+C reaches Terminal as an interrupt), the app handles the editing shortcuts itself: Ctrl+C copies selected text in the Chat box, search field or a reply, Ctrl+V pastes into a field, Ctrl+X cuts and Ctrl+A selects all. Right-click a text field for Cut, Copy, Paste and Select all. In Terminal, Ctrl+C copies when text is selected (with no selection it interrupts the CLI), Ctrl+V pastes, and Ctrl+Shift+C/V always copies and pastes. On macOS, Cmd+C/Cmd+V work everywhere through the Edit menu.

## Updates

The update button in the sidebar footer checks the latest GitHub release (at startup and when clicked), downloads the installer for this system with a progress bar, and then offers **Restart to update**:

- Windows: runs the NSIS installer silently; it installs and starts the new version.
- macOS: replaces the app bundle from the downloaded zip and reopens it (the app must be in a writable place such as `/Applications`).
- Linux AppImage: replaces the running AppImage file and starts it. Linux tar.gz build: unpacks the new version under the app's userData `versions/` folder and starts it.

The bundled CLI is part of the app, so one update brings both up to date. The app also checks the bundled CLI version and downloads the release CLI binary if it is older, so Terminal always runs the latest `meccha`. Asset downloads use the release's browser download URL and ask GitHub for `application/octet-stream`, then check the expected size, so API JSON metadata can never be saved as an installer. On Windows the installer is checked (PE header and size) and started through a small `.cmd` script in a `cmd.exe` process after the app quits. The script file is used because Node escapes quotes in a `cmd.exe` argument with backslashes, which `cmd` does not understand, and an inline script failed without running the installer. The installer gets `/S --updated --force-run`, so the silent install replaces the old files and starts the new app again. `MECCHA_UPDATE_URL` points the check at a mirror or fork that answers like GitHub's `releases/latest`; `GITHUB_TOKEN` lifts GitHub's rate limit.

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

## Tests and playtest

```bash
cd desktop
npm test            # updater: version compare, asset choice per platform, release parsing
npm run playtest    # writes desktop/playtest-out/
xvfb-run -a npx electron . --no-sandbox --playtest=/tmp/meccha-playtest
```

The playtest drives the real window and checks 25 things, including: the real CLI starts in the PTY in bypass mode, runs a shell line, and replies in Chat; a chat with Bash runs a tool call under Bypass without asking; two turns resume the same session; CLI session history loads into Chat; an untrusted folder shows the Trust button and trusts the folder; and the update button finds, downloads and stages a new version from a local test release server. Screenshots and `report.json` go to the given folder. Headless Linux needs `xvfb-run`; Windows and macOS run it directly.

## Layout

| File | Purpose |
| --- | --- |
| `main.js` | Electron main process: windows, binary lookup, PTY terminals, chat subprocesses, sessions, trust, updates, playtest |
| `updater.js` | Release check, installer choice per platform, download with progress |
| `preload.js` | Context-isolated bridge (`window.meccha`) |
| `renderer/index.html`, `styles.css`, `app.js` | Sidebar, chat view, terminal view, update box |
| `renderer/markdown.js` | Small escape-first Markdown renderer (code copy, tables) |
| `scripts/copy-vendor.js` | Copies xterm.js and its addons into `renderer/vendor/` after install |
| `scripts/updater.test.js` | Node tests for the updater |
