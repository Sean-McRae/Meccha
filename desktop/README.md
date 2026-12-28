# Meccha Desktop

The Meccha CLI in a desktop window. It runs natively on Windows, macOS and Linux — no WSL needed.

The app is a window around the real `meccha` binary, not a second product:

- **Chat** — an OpenWebUI-style conversation that runs `meccha -p --output-format stream-json --include-partial-messages` in the selected folder and continues each chat with `-r <session-id>`. Streaming text, thinking blocks, tool cards with results, token and time counts.
- **Terminal** — the unchanged interactive TUI in a real PTY (xterm.js + node-pty), with the same keys, pickers, dialogs, subagent panel and commands.

Both views share the workspace folder, the same config (`~/.config/meccha`, `%APPDATA%\meccha`), the same sessions and the same permissions. Nothing of the CLI is reimplemented; if a feature exists in the CLI, it exists here.

The permission mode in the top bar applies to Chat (print mode cannot ask questions; use Terminal when you want to approve each action interactively). A folder that Meccha has not been trusted in shows the CLI's trust screen in Terminal, and a note under a Chat reply.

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

`extraResources` puts `desktop/vendor/meccha` into the app's resources. Outputs: `Meccha-<version>-linux-x64.AppImage` and `.tar.gz`, `Meccha-<version>-win-x64.exe` (NSIS) and `.zip`, `Meccha-<version>-mac-x64.dmg` and `.zip`. CI builds all three in `.github/workflows/desktop.yml` on every `v*` tag and uploads them to the GitHub release beside the CLI binaries.

## Playtest

The playtest drives the real window: it starts the real CLI in the PTY, runs a shell line, sends two real chat turns and checks that the second resumes the same session. Screenshots and `report.json` go to the given folder.

```bash
cd desktop
npm run playtest                                    # writes desktop/playtest-out/
xvfb-run -a npx electron . --no-sandbox --playtest=/tmp/meccha-playtest
```

Headless Linux needs `xvfb-run`; Windows and macOS run it directly.

## Layout

| File | Purpose |
| --- | --- |
| `main.js` | Electron main process: windows, binary lookup, PTY terminals, chat subprocesses, playtest |
| `preload.js` | Context-isolated bridge (`window.meccha`) |
| `renderer/index.html`, `styles.css`, `app.js` | Sidebar, chat view, terminal view |
| `renderer/markdown.js` | Small escape-first Markdown renderer |
| `scripts/copy-vendor.js` | Copies xterm.js and its addons into `renderer/vendor/` after install |
