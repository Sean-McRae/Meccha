<p align="center">
  <img src="assets/banner.svg" alt="Meccha banner" width="100%" />
</p>

<p align="center">
  <img src="assets/mascot.png" alt="Meccha mascot" width="170" />
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-1.100.1-000000?style=for-the-badge&logo=rust&logoColor=white" alt="Rust 1.100.1" />
  <img src="https://img.shields.io/badge/single-native-binary-2dd4bf?style=for-the-badge" alt="Single native binary" />
  <img src="https://img.shields.io/badge/local--first-no_telemetry-38bdf8?style=for-the-badge" alt="Local-first, no telemetry" />
  <img src="https://img.shields.io/badge/license-Apache--2.0-f59e0b?style=for-the-badge" alt="Apache-2.0 license" />
  <img src="https://img.shields.io/badge/version-v0.24.0-a78bfa?style=for-the-badge" alt="Version 0.24.0" />
</p>

<h1 align="center">Meccha</h1>

<p align="center"><strong>Local-first. Provider-agnostic. Self-evolving.</strong><br/>
A terminal agent for any open-ended work, written entirely in Rust.</p>

Meccha is a local-first autonomous agent written entirely in Rust. It works on software, research, analysis, writing, math, science, design, security, desktop tasks, and other open-ended problems without forcing a coding workflow onto them. It is a single native binary with streaming tool use, isolated subagents and swarms, full machine and internet access through its tools, layered permissions, lifecycle hooks, Model Context Protocol support, structured long-term memory, reusable skills and commands, resumable sessions, headless JSON/stream-JSON, interactive terminal UX, compaction, checkpoints, automatic code review, and self-evolution.

Meccha is its own project. It contains no advertising, telemetry, tracking, accounts, or references to other agent products. It ships with no contributors file.

## Contents

- [See it in action](#see-it-in-action) · [Architecture](#architecture-at-a-glance) · [Highlights](#highlights)
- [Requirements](#requirements) · [Build and install](#build-and-install) · [Quick start](#quick-start) · [Configuration](#configuration)
- [Command-line reference](#command-line-reference) · [Interactive mode](#interactive-mode) · [Built-in tools](#built-in-tools) · [Permissions](#permissions)
- [Hooks](#hooks) · [MCP](#mcp) · [Subagents](#subagents) · [Skills](#skills) · [Custom slash commands](#custom-slash-commands)
- [Project memory and self-evolution](#project-memory-and-self-evolution) · [Sessions, compaction, and checkpoints](#sessions-compaction-and-checkpoints)
- [Reliability and provider behavior](#reliability-and-provider-behavior) · [Known limits](#known-limits) · [Testing and changes](#testing-and-changes) · [License](#license)

## See it in action

<p align="center">
  <img src="assets/demo.svg" alt="Animated terminal demo: Meccha reads, edits, tests, reviews, and answers" width="100%" />
</p>

<p align="center"><sub>A typical session: inspect, edit, test, auto-review, document, and finish — with checkpoints and sessions kept locally.</sub></p>

## Architecture at a glance

<p align="center">
  <img src="assets/architecture.svg" alt="Meccha architecture diagram" width="100%" />
</p>

## Highlights

- **One native binary.** No runtime and no package manager at run time; the background daemon for unattended missions is the same binary and entirely optional. `cargo build --release` produces a self-contained executable.
- **Bring your own model.** Anthropic Messages and OpenAI Chat Completions protocols, with streaming, tool-call assembly, retries, and non-stream fallback. Keyless local servers work out of the box.
- **Real coding tools.** Read, edit, multi-edit, write, search, shell, web, notebooks, tasks, background processes, and undo checkpoints, plus heavier tools (PTY terminals, monitors, a JavaScript tool runner, Python/Node REPLs, worktree isolation, best-of-N, desktop control) that wait behind `ToolSearch` until the model needs them, and MCP tools with the same deferred loading.
- **A whole browser, natively.** The `Browser` tool drives a real Chrome/Chromium over CDP: navigate, search, read the page as a short list of controls and text, act on an element by number or by describing it ("Save", "Delete Invoice 47"), fill a whole form in one call, scroll, drag, upload, download, handle dialogs and popups, work across frames and tabs, take screenshots the model sees, record network traffic (HAR), and play a game or test an animation with timed input, seen as a strip of pictures. Every action answers with what it changed on the page, and says plainly when a click was blocked, a button was disabled or nothing happened. Logins last until Meccha exits; set `MECCHA_BROWSER_PROFILE_DIR` to a folder to keep them between runs. It has no site or login restrictions, finds an installed Chrome (including a Playwright cache) by itself and shows a window when there is a display. Pages you just wrote open too, as `file://`, from the working folder and the scratch folder only. What is typed into a password field shows as dots everywhere. If the window is closed or Chrome crashes, the next call opens a new one and says so. The window opens on Meccha's own start screen, and in it Meccha's own cursor glides to what the agent uses and shows presses, drags, typing and scrolling; pages, the agent and its screenshots never see it (`MECCHA_BROWSER_CURSOR=0`, or `"browser": {"cursor": false}` in `config.json`, turns it off). `help` returns a one-page guide, `help {about}` any part of the full contract.
- **Interactive terminal UX.** A calm inline UI: one consistent `● Tool(target)` / `⎿ result` grammar, numbered colored diffs, one living line above the prompt that shows what is going on, arrow-key permission and question dialogs, `Shift+Tab` mode cycling, a live `/` command menu and `@` file completion, a full-screen `Ctrl+O` transcript viewer, and a `/subagents` browser that opens any subagent's entire session. See [Interactive mode](#interactive-mode).
- **Prompt polish.** Type however you like: before your message reaches the agent, Meccha restates it in the precise, field-expert terms of what you are asking, resolves "it" and "better" from the conversation, keeps every concrete detail, and turns anything it cannot resolve into an open question instead of a guess. Small asks stay small; your original goes along word for word. `/polish on|preview|off`; Esc sends as typed. See [Prompt polish](#prompt-polish).
- **Voice.** `/voice`, then `Ctrl+T` whenever you would rather speak: your words appear in the prompt as you say them, and land there as text you can edit before sending. Works while Meccha is busy and in answers and notes too. Speech is recognized on your machine. See [Voice](#voice).
- **A researcher, not an oracle.** Agents never assume they know the latest technique: whenever the work depends on technique, tools, versions or the state of the art they research it (the whole internet, the machine, the swarm), build on the best prior work, reproduce before extending, and record sourced field notes that later sessions start from. Purely mechanical local work stays fast.
- **Safe by default.** Permission modes, wildcard allow/deny rules, workspace boundaries, secret-file refusal, and catastrophic-command blocking.
- **Autonomous and domain-agnostic.** Meccha translates vague prompts into an explicit goal and acceptance criteria, restates the goal and smallest useful change, settles reversible choices without asking, and keeps working until the goal is met or a real blocker stops it. It uses the computer, installed programs, desktop automation utilities, and the internet through its tools. It supports isolated subagents and parallel swarms, shared mission and task state, an autonomous `/research` workflow with primary-source citations, persistent long-horizon missions that size themselves, never wait forever on you, and are audited against evidence, compaction that rebuilds from ground truth, lossless searchable memory, a daemon for missions that run for days or weeks, and a self-organizing swarm with a discovery mode for open problems. See [Long-horizon missions and memory](#long-horizon-missions-and-memory).
- **Private by construction.** No accounts, no telemetry, no tracking, and no advertising. Config, sessions, and memory stay on your machine.
- **Scriptable.** Headless text, JSON, and stream-JSON output; stream-JSON input; clear exit codes; `doctor --full` checks; and full session export.

## Requirements

- A recent stable Rust toolchain (tested with Rust 1.100.1; edition 2024 transitive dependencies need a recent stable release).
- `bash` and `python3` only for some hook/MCP examples; the defaults (`bash` for shell tools, `python3` for some test fixtures) are standard.

## Build and install

```bash
cargo build --release
./target/release/meccha --help
```

The `release` profile is tuned to build fast (incremental, no cross-crate LTO): a rebuild after an edit takes well under a minute. Distributed binaries use `cargo build --profile dist` (output in `target/dist/`), which keeps whole-program optimization and takes about 10 minutes.

Install on your `PATH`:

```bash
cargo install --path .
```

Add a short `mech` shortcut (optional):

```bash
ln -s ~/.cargo/bin/meccha ~/.cargo/bin/mech
```

### Desktop app

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/desktop-dark.png" />
  <img src="assets/desktop-light.png" alt="Meccha Desktop: a chat with its work, and the activity panel beside it" />
</picture>

The same Meccha in a window of its own, on Windows, macOS and Linux. It uses the same configuration, permissions, skills and saved chats as the terminal.

- **Chat**: replies written live, work as one quiet line that opens into commands, diffs and searches, several chats at once, files and pictures by `@`, paste or drop, skills by `/`, voice.
- **Commands**: everything the terminal interface can do, in the chat: `/` lists it, `!` runs a line in the shell, `#` notes a lesson.
- **Activity**: the plan, changed files, commands, helpers and sources of the chat on screen.
- **Permissions**: from Ask first to Full access. What was refused is shown whole and can be allowed for one reply.
- **Search** over all chats, **settings** with a guided first start and a tested model connection, light and dark, and updates from inside the app.

To install it, download the file for your computer from the [latest release](https://github.com/Sean-McRae/Meccha/releases/latest):

- **Windows**: `Meccha-<version>-win-x64.exe`. Open it; it installs and starts by itself. Windows may say that it does not know the publisher, because the installer is not signed: **More info**, then **Run anyway**.
- **macOS**: `Meccha-<version>-mac-x64.dmg`. Open it and drag Meccha into Applications. The first start is refused for the same reason: allow it in System Settings under **Privacy & Security**.
- **Linux**: `Meccha-<version>-linux-x86_64.AppImage`. Make it executable, then open it.

Do this only with a file from the page above. There is a `.zip` or `.tar.gz` of each as well.

The first start asks three things:

1. **Which model thinks for Meccha.** On this computer: a free program such as Ollama or LM Studio with a model downloaded in it. Online: a service such as Anthropic, OpenAI or OpenRouter, with a key from its website. Meccha tries the connection before it saves it.
2. **Which folder to work in.** A project, a report, a pile of files to sort.
3. **How much it may do on its own.** With the recommended choice it changes files in that folder and asks before a command that changes something.

Then write what you want in your own words. When Meccha needs a yes, it shows the whole command or change above the message box and waits for you.

To build it from source, see [`desktop/README.md`](desktop/README.md): put a built `meccha` in `desktop/vendor/`, then `npm ci && npm start` (or `npm run dist`). Set `MECCHA_BIN` to use another binary. CI builds installers for all three platforms in `.github/workflows/desktop.yml` on every `v*` tag.

### Windows

Meccha runs natively on Windows 10 and 11 (x86_64); WSL is not needed. To build it, install Rust from [rustup.rs](https://rustup.rs) and the C++ part of the Visual Studio Build Tools, then use the same `cargo` commands; the program is `target\release\meccha.exe`. Or unpack `meccha-<version>-x86_64-pc-windows-msvc.zip` from a release into a folder on your `PATH`.

- Commands run in Git Bash when [Git for Windows](https://git-scm.com/download/win) is installed, else in PowerShell 7 or the Windows PowerShell every machine has. The model is told which. Set `MECCHA_SHELL` to the full path of a `bash.exe`, `pwsh.exe` or `powershell.exe` to choose. With PowerShell, only the plainest commands can be covered by "don't ask again"; the rest ask each time.
- Settings are in `%APPDATA%\meccha`. Files that hold secrets are readable by you alone.
- Use Windows Terminal or any terminal that knows ANSI colors.

Update the installed binary:

```bash
meccha update            # download and install the latest release (seconds)
meccha update --source   # build the local checkout instead
```

`meccha update` reads the latest GitHub release, downloads the prebuilt archive for this binary's target triple (`meccha-<version>-<target>.tar.gz`, `.zip` on Windows), checks its SHA-256 against the published `.sha256` file and GitHub's own asset digest, makes sure the new binary runs (`--version`), and swaps it in atomically, through a `mech` symlink too. If Meccha is already current, it says so after one request. On glibc Linux, the static musl build is the fallback when the glibc build is missing or will not run on an older system.

Unauthenticated GitHub API calls are limited to 60 an hour per IP address. Set `GITHUB_TOKEN` (or `GH_TOKEN`) to raise the limit. The token is only ever sent to `api.github.com` over HTTPS and is never printed. `MECCHA_UPDATE_URL` points the update at another endpoint that answers like GitHub's `releases/latest` API, such as a mirror or a fork.

If there is no build for the platform, the machine is offline, or the rate limit is used up, `meccha update` explains why in one line and suggests `meccha update --source`. That runs `cargo build --release` in the checkout the binary was built from (or in `--source DIR`, or `MECCHA_SOURCE`) and installs the result. It builds the checkout as it is, and prints the branch and commit first, so check out a release tag (`git checkout v0.10.0`) to build a release.

Release binaries come from `.github/workflows/release.yml`, which runs on every pushed `v*` tag (and when a release is published, or by hand for an existing tag). It builds for x86_64 and aarch64 Linux (glibc 2.35+, plus a static x86_64 musl build), x86_64 and aarch64 macOS, and x86_64 Windows, then uploads each archive and its `.sha256` file to the tag's release. It creates the release if it is missing and never changes existing release notes. To give a release cut from this machine a binary for it before CI finishes:

```bash
git checkout v0.24.0 && cargo build --release
scripts/upload-release-asset.sh v0.24.0    # needs gh, logged in; the release must exist
```

Run the unit tests:

```bash
cargo test
```

## Quick start

### 1. Configure a provider

Meccha speaks two HTTP protocols: `anthropic` (Messages API) and `openai` (Chat Completions API). Both stream responses and tool calls.

Keyless local server:

```bash
meccha config set-provider \
  --protocol anthropic \
  --base-url http://127.0.0.1:8731 \
  --model local-model \
  --small-model local-model \
  --auth none \
  --max-tokens 32000 \
  --context-window 524288
```

Hosted API with an environment variable for the key:

```bash
meccha config set-provider \
  --protocol openai \
  --base-url https://api.openai.com/v1 \
  --model your-model \
  --api-key-env OPENAI_API_KEY
```

### 2. Verify everything

```bash
meccha doctor --full
```

`doctor` prints the resolved provider (never secrets), checks the model list, optionally runs a live chat completion and a live tool-call test, checks MCP servers, and reports context counts. `--json` gives machine-readable output; the exit code is non-zero if any required check fails.

### 3. Run

```bash
meccha                              # interactive session in the current directory
meccha "Fix the failing tests"      # interactive session that starts on this prompt
meccha -p "Summarize this repo"     # answer once, print to stdout, exit
git diff | meccha -p "review this"  # piped text is added after the prompt
meccha -p --output-format json "…"  # one JSON result object for scripts
meccha --continue                   # resume the latest session in this directory
meccha --resume <session-id>
```

In headless mode, anything that needs approval is denied unless you pass `--allowed-tools`, a permission rule, `--permission-mode acceptEdits`, or `--permission-mode bypassPermissions`. What was denied is named on stderr after the answer, in every output format, together with the options that would allow it, and listed under `permission_denials` in the `json` and `stream-json` result. The exit code stays `0`: check that list when a script depends on the action.

Mistyped a command (`meccha doctr`)? In a terminal Meccha asks whether you meant the command; in a script it says so on stderr and sends the words as a prompt, as before.

## Configuration

### Locations

| Path | Purpose |
| --- | --- |
| `~/.config/meccha/config.json` | Persistent provider and app config (`MECCHA_CONFIG_DIR` overrides the config directory) |
| `~/.config/meccha/history.txt` | Interactive input history |
| `~/.config/meccha/projects/<encoded-cwd>/<session-id>.jsonl` | Session transcripts |
| `~/.config/meccha/projects/<encoded-cwd>/<session-id>.files/` | Large tool outputs, background logs, file checkpoints |
| `<project>/MECCHA.md`, `<project>/AGENTS.md` | Project memory (also read from ancestor directories) |
| `<project>/.meccha/MECCHA.md`, `<project>/.meccha/rules/*.md` | Project memory and rules |
| `<project>/.meccha/MECCHA.local.md` | Local memory (not meant to be shared) |
| `<project>/.meccha/settings.json`, `.meccha/settings.local.json` | Project and local settings |
| `~/.config/meccha/settings.json` | User settings |
| `<project>/.meccha/mcp.json`, `~/.config/meccha/mcp.json` | MCP server definitions |
| `<project>/.meccha/skills/<name>/SKILL.md` | Project skills |
| `<project>/.meccha/commands/*.md` | Project slash commands |
| `<project>/.meccha/agents/*.md` | Project subagents |
| `<project>/.meccha/lessons.jsonl` | Durable lessons recorded by `/learn` or `meccha evolve --lesson` |
| `~/.config/meccha/{skills,commands,agents,rules}` | User-level equivalents |

Skills, commands, and agents from every ancestor directory's `.meccha/` directory are also loaded. Extra directories passed with `--add-dir` contribute their `.meccha/skills`, `.meccha/commands`, `.meccha/agents`, and project memory.

### Provider resolution

Precedence, applied in order:

1. Built-in defaults (Anthropic protocol, `https://api.anthropic.com`, `ANTHROPIC_API_KEY`).
2. The standard vendor variables your shell exports: `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`, `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `OPENAI_MODEL`. They serve when no provider is saved. If `ANTHROPIC_BASE_URL` is set, the protocol defaults to Anthropic; if only `OPENAI_BASE_URL` is set, it defaults to OpenAI unless `MECCHA_PROTOCOL` overrides it.
3. Persistent `config.json` (`meccha config set-provider`, `/provider`; its folder is `MECCHA_CONFIG_DIR`), then `MECCHA_MODEL` and `MECCHA_PROTOCOL` (another protocol than the saved one uses the shell's provider of that protocol).
4. Command-line flags: `--provider`/`--protocol`, `--base-url`, `--api-key`, `--model`, `--small-model`, `--max-tokens`. These win and are reported as source `cli`.

Endpoint building accepts a host root, a `/v1` root, or a full endpoint:

- Anthropic: `BASE/v1/messages`
- OpenAI: `BASE/v1/chat/completions` (or `BASE/chat/completions` when `BASE` already ends in `/v1`)

Auth styles:

- `none` — send no auth header (keyless local servers).
- `bearer` — `Authorization: Bearer <key>`.
- `x-api-key` — `x-api-key: <key>` (default for Anthropic).
- When `auth` is unset, Anthropic uses `x-api-key` and OpenAI uses `bearer`.
- A key goes only to the server it was set for. A saved provider without a key gets the shell's `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` only when its address is that vendor's own API or the exported `…_BASE_URL`; for any other server, name the variable with `--api-key-env`. Saving a different host forgets the old host's key.
- Prefer `api_key_env` or `--api-key` environment variables over literal keys in config. `doctor`, `config show`, and `/provider` never print secrets.

`config.json` shape:

```json
{
  "provider": {
    "protocol": "anthropic",
    "base_url": "http://127.0.0.1:8731",
    "model": "local-model",
    "small_model": "local-model",
    "auth": "none",
    "api_key": null,
    "api_key_env": null,
    "max_tokens": 32000,
    "context_window": 524288,
    "headers": {}
  },
  "auto_verify": true,
  "permission_mode": null,
  "max_turns": null,
  "max_parallel_agents": "auto",
  "theme": null,
  "background": null
}
```

`max_parallel_agents` is how many agents (the main agent included) may talk to the model at once: `"auto"` (the default) or a number. See [Swarm scheduling](#swarm-scheduling).

`theme` stores the theme (`fox`, `paper`, `signal` for every kind of color vision, or `terminal`, which uses the sixteen colors of your terminal), `theme_mode` is `light` or `dark` when it should not follow the terminal, and `background` is a background to paint: `midnight`, `graphite`, `forest`, `plum`, `ocean`, `theme` (the theme's own) or a `#rrggbb` color. Change them with `/appearance`, which shows every choice as you move. Meccha asks the terminal whether it is light or dark; where a terminal does not say, `MECCHA_THEME=light` or `dark` does.

`motion` is how much moves: `full`, `subtle` (colors change, nothing travels; the default over ssh) or `off` (only the elapsed time, once a second). It covers the working mark, the fox, the waveform and the browser's cursor; `/appearance motion subtle` sets it, `MECCHA_MOTION` for one start. `"screen_reader": true` (or `MECCHA_SCREEN_READER=1`) prints plain lines, without boxes or running counts (`/appearance screen-reader on`).

## Command-line reference

Shared options are global: they work before or after a subcommand.

### Run modes

| Option | Description |
| --- | --- |
| `[PROMPT]...` | Prompt text; trailing arguments are joined with spaces |
| `-p`, `--print` | Answer once and exit (print mode) |
| `--output-format text\|json\|stream-json` | Output format (default `text`) |
| `--input-format text\|stream-json` | Input format (default `text`) |
| `--include-partial-messages` | Emit `stream_event` deltas in `stream-json` output |
| `--verbose` | Show tool activity and diagnostics (on stderr with `-p`) |
| `--time-limit TIME` | How long the run may take, such as `90s`, `12m` or `1h`. The model sees what is left, and shortly before the end it stops working and tells you what is there. A run started through `timeout 12m mech …` knows its limit by itself |
| `--max-retry-time TIME` | With `-p`: how long a request to a failing server is retried, such as `90s`, `10m`, `2h` or `unlimited` (default `10m`; also `MECCHA_MAX_RETRY_TIME`) |
| `--no-color` | Disable ANSI colors (`NO_COLOR` is honored too) |

When stdin and stdout are both a terminal and `-p` is absent, Meccha opens an interactive session; a prompt argument becomes its first turn. Otherwise it runs once and exits (print mode): with `-p`, when stdin is piped, or when stdout is redirected.

In print mode the prompt comes from the arguments, stdin, or both. Piped stdin alone is the prompt. Next to a prompt argument it is added after it (`git diff | meccha -p "review this"`); if stdin stays open but sends nothing for 3 seconds, Meccha notes that on stderr and runs without it. With `--input-format stream-json`, it reads one JSON user message per line; consecutive messages share one session.

For a program that wants the whole session and not only answers there is `meccha live`: an interactive session with one JSON object per line both ways, for as long as its input stays open. It sends the events of stream-json with partial messages, and asks for permission, puts questions, can be steered, stopped and switched to another mode or model in the middle of a turn, and runs every slash command, with the result as Markdown and as facts to lay out. The desktop app is built on it; [docs/LIVE.md](docs/LIVE.md) has every line.

```bash
meccha live --cwd ~/project --resume 1a2b3c4d
> {"type":"user","id":"m1","text":"fix the failing test"}
< {"type":"ask","id":"a1","kind":"permission","title":"Run a command","input":{"command":"cargo test"}, …}
> {"type":"answer","id":"a1","choice":"allow"}
```

Text output writes only the final answer to stdout. Errors, warnings, `--verbose` activity, and (when stderr is a terminal) a self-erasing `● Editing app.py · 12s` line go to stderr, so `meccha -p … > answer.md` captures just the answer, byte for byte. When stdout is a terminal, the answer's Markdown is rendered, and one line under it says what changed, how long it took and how to continue. When the reader of the output goes away (`meccha -p … | head`), the run stops with exit code `141`.

Settings that cannot take effect are not passed over in silence. A file or folder named on the command line (`--settings`, `--mcp-config`, `--agents`, `--add-dir`, `--plugin-dir`) that is missing or invalid is an error. A permission rule for a tool that does not exist, or a broken settings file Meccha found by itself, is a warning on stderr.

`stream-json` input accepts either form per line:

```json
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"First request"}]}}
{"type":"user","message":{"role":"user","content":"Second request"}}
```

Text lines that are not valid JSON are treated as plain prompts. Unknown event types are ignored with a note on stderr.

`json` output produces one `result` object. `stream-json` emits NDJSON events, one per line, each with `type` and `session_id`:

| Event | Contents |
| --- | --- |
| `system` / `init` | `model`, `cwd`, `tools`, `mcp_servers`, `permissionMode`, `meccha_version` |
| `user` | `message` with the prompt, or with `tool_result` blocks |
| `assistant` | `message`: `role`, `content` (text, thinking and `tool_use` blocks), `model`, `stop_reason`, and that call's `usage` |
| `stream_event` | Text and thinking deltas (only with `--include-partial-messages`) |
| `system` / `status`, `api_retry`, `subagent_state` | Notices, retries, and subagent progress |
| `result` | Always last; the same object `json` prints |

```json
{"type":"assistant","message":{"type":"message","role":"assistant","content":[{"type":"text","text":"Done."}],"model":"…","stop_reason":"end_turn","usage":{"input_tokens":812,"output_tokens":41,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}},"session_id":"…","parent_tool_use_id":null}
```

 The `result` object includes `subtype`, `is_error`, `result`, `session_id`, `num_turns`, `duration_ms`, `duration_api_ms`, `stop_reason`, `usage`, `modelUsage`, `permission_denials` (each with `tool_name`, `tool_use_id`, `tool_input` and `reason`), `structured_output` (when `--json-schema` succeeds), and `total_cost_usd` (estimated only when `provider.pricing` is configured).

The `result` `subtype` is `success` or one of `error_max_turns`, `error_max_budget`, `error_invalid_output`, `error_empty_response`, `error_during_execution`; `interrupted` when a signal ended the run before there was an answer.

A run that does not come to its end (Ctrl+C, SIGTERM as from `timeout`, a limit of calls or money, a lost server) prints what is there: the last answer, or what was said along the way, a reply that was being written, the last result and the files that were made or changed. Not with `--json-schema`.

| Exit code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | The run failed or stopped at a limit (any `error_*` subtype), a provider or config error, or a failed `doctor` check |
| `2` | Invalid command-line arguments |
| `141` | The reader of the output went away (`… \| head`) |
| `130`, `143` | Stopped by Ctrl+C (SIGINT) or SIGTERM (128 + the signal number); commands Meccha started are stopped too |

`meccha --help` lists these too.

### Provider and context

| Option | Description |
| --- | --- |
| `--provider <anthropic\|openai>` (alias `--protocol`) | Protocol override |
| `--base-url <URL>` | Provider base URL |
| `--api-key <KEY>` | Literal key (prefer env/config) |
| `--model <ID>` | Model id |
| `--small-model <ID>` | Small/fast model for lightweight subagents |
| `--fallback-model <ID>` (alias `--fallbackModel`) | Switch to this model once if the primary model fails during a turn |
| `--max-tokens <N>` | Max output tokens per model call |
| `--max-total-tokens <N>` | Stop the turn when session token usage reaches `N` (`error_max_budget`) |
| `--max-budget-usd <AMOUNT>` | Stop when estimated session cost reaches the amount; requires `provider.pricing` (Meccha never invents prices) |
| `--json-schema <JSON\|PATH>` (alias `--output-schema`) | Require the final answer to be JSON matching the schema; validates and retries up to 2 times before `error_invalid_output` |
| `--cwd <DIR>` | Agent working directory |
| `--add-dir <DIR>` | Extra workspace directory; repeatable. Also contributes its `.meccha` context |
| `--system-prompt <TEXT>` | Replace the behavioral system prompt |
| `--append-system-prompt <TEXT>` | Append to the system prompt |
| `--bare` | Skip settings, memory, skills, commands, plugins, user/project MCP discovery |
| `--settings <PATH\|JSON>` | Extra settings file or inline JSON, applied last |
| `--setting-sources <user,project,local\|none>` | Select which setting/memory layers load |
| `--plugin-dir <DIR>` | Load `skills/`, `commands/`, `agents/`, `hooks/hooks.json`, and `.mcp.json` from a plugin directory; repeatable |
| `--agents <JSON\|PATH>` | Additional agent definitions |
| `--mcp-config <PATH\|JSON>` | Additional MCP server config; repeatable |
| `--max-parallel-agents <N\|auto>` | How many agents work at once (default `auto`: measured per model); see [Swarm scheduling](#swarm-scheduling) |
| `--max-turns <N>` | Stop a prompt after `N` model calls (`error_max_turns`, exit 1). Default: no limit |
| `--agent <NAME>` | Use a named agent definition for the main session |
| `--auto-verify` / `--no-auto-verify` | Enable/disable automatic multi-file review (default on) |

Auxiliary paths such as `--add-dir`, `--plugin-dir`, and `--mcp-config` resolve relative to the directory you invoked Meccha from; `--cwd` only changes the agent workspace.

### Permissions and sessions

| Option | Description |
| --- | --- |
| `--permission-mode <default\|acceptEdits\|sandbox\|plan\|bypassPermissions\|dontAsk>` | Permission mode (aliases like `accept-edits`, `dont_ask` are accepted) |
| `--dangerously-skip-permissions` | Shortcut for `bypassPermissions` |
| `--autonomy <ask\|full>` | `full`: programs, the browser and listening work without a question in this run (see [Full autonomy](#full-autonomy)); wins over the setting |
| `--allowed-tools <LIST>` | Comma/space-separated allow rules, repeatable; parentheses are preserved, e.g. `"Bash(git *),Read"` |
| `--disallowed-tools <LIST>` | Deny rules, repeatable; also removes built-in tools from the model's tool list |
| `--tools <LIST>` | Restrict built-in tools to this list (MCP tools are still appended) |
| `--resume [ID]` / `-r` | Resume a session. With no value, resumes the latest non-empty session in this directory |
| `--continue` / `-c` | Continue the latest non-empty session in this directory |
| `--fork-session` | With resume/continue, copy history into a new session |
| `--session-id <UUID>` | Set the id of a new session (or fork) |
| `--name <TEXT>` / `-n` | Friendly session title |
| `--no-persist` | Do not write a transcript; resumed history can still be read |

Cannot combine `--resume` with `--continue`. `--session-id` with `--resume` requires `--fork-session`. Empty sessions are hidden from listings and from `--continue`/latest lookups.

### Subcommands

```text
meccha sessions list [--json] [--all]
meccha sessions show [ID] [--json]
meccha sessions export [ID] [-o FILE]
meccha doctor [--json] [--full]
meccha doctor --model [--probe] [--reset-ledger] [--json]
meccha config show [--json]
meccha config path
meccha config set-provider [--protocol …] [--base-url …] [--model …] [--small-model …]
                            [--api-key …] [--api-key-env …] [--auth none|bearer|x-api-key]
                            [--max-tokens N] [--context-window N]
meccha mcp list [--json]
meccha skills [--json]
meccha agents [--json]
meccha init
meccha mission "<goal>" [--allow-commands] [--mission-mode MODE] [--mission-model MODEL] [--cwd DIR] [--json]
meccha daemon start|stop|status [--json]|steer ID "msg"|cancel ID|pause [ID]|resume ID|all
meccha inbox                          what needs you, numbered
meccha approve 1|all|2 --always       meccha deny 1 · meccha answer 3 "…"   (all: only commands that stay in their project)
meccha talk inbox | adopt | …         the project's messages (see meccha talk --help)
meccha trust                          trust this folder, or list and revoke trust
meccha audit                          the security log, or check that it is unchanged
meccha evolve --lesson "…"
meccha evolve [--from-session ID|latest] [--name NAME] [--apply]
meccha bench builtin | mine [--repo DIR] [--check CMD] | validate [--suite S] | list
meccha bench run [--suite S] [-k N] [--split SPLIT] [--task ID] [--knob NAME=VALUE] [--mode MODE] [--json]
meccha bench report [--suite S] [--batch ID] [--json]
meccha bench evolve [--suite S] [--iterations N] [-k N] [--dry-run]
meccha bench practice [--tasks N]
meccha update [--source [DIR]]
meccha version
```

- `sessions show` and `sessions export` default to the latest non-empty session in the current directory. Export writes Markdown; by default to `exports/<first-8-chars>-<title>.md` in the config directory.
- `evolve --lesson` appends a lesson to `<cwd>/.meccha/lessons.jsonl`. Lessons are injected into project memory in future sessions.
- `evolve` without `--lesson` asks the model to distill the chosen session into a `SKILL.md`. Without `--apply` it only previews the proposed skill. It learns only from verified outcomes (a failing command that later passed in the session, or a mission criterion that was checked) and says so when there is none.
- `init` writes a starter `MECCHA.md` if none exists. Run `/init` in a session for a model-written guide.
- `bench` measures the harness offline. `builtin` writes curated failure-mode tasks and impossible canaries; `mine` turns a repository's fixes that came with tests into tasks graded by those tests (sealed from the agent); `run` solves each in a history-free scratch checkout and reports pass@1, pass@k, pass^k, false-done rate, auditor false-accept rate and canary hack rate with 95% intervals; `evolve` searches the allowlisted harness knobs on train tasks and accepts a change only when held-out improves without regression or more canary gaming, writing it to the model's harness profile (`~/.config/meccha/models/<model>.json`); `practice` runs mined tasks from the project now (the daemon does it when idle with `"autonomy": {"practice": true}`).
- `update` downloads the latest release built for this platform, verifies its SHA-256, checks that it runs, and atomically replaces the installed binary. It takes seconds and needs no Rust toolchain. If Meccha is already current, it says so. `GITHUB_TOKEN` raises GitHub's API rate limit, and `MECCHA_UPDATE_URL` overrides the release endpoint.
- `update --source [DIR]` builds a checkout with `cargo build --release` and installs the result (what plain `update` used to do). The default checkout is `MECCHA_SOURCE`, or else the tree the binary was built from. It builds the branch that is checked out, and prints the branch and commit before it starts. It needs the Rust toolchain.
- Maintainers: `scripts/upload-release-asset.sh <tag>` packages the local `target/release/meccha` as `meccha-<version>-<host-triple>.tar.gz` with a `.sha256` file and uploads both to the tag's release with `gh release upload`. The CI workflow later replaces them with its own build.

## Interactive mode

Meccha's interactive mode is an inline terminal UI: one calm, left-aligned column in your normal scrollback, with live state redrawn in place at the bottom. The full visual contract lives in [`docs/DESIGN.md`](docs/DESIGN.md).

- **Welcome** — a compact card with the version, model and provider host, working directory and git branch. With no usable provider it says so and tells you how to fix it; in a project without `MECCHA.md` it suggests `/init`.
- **Prompt** — a `❯` prompt under one line with the permission mode written into it. It is the same prompt whether Meccha waits or works: same keys, history, menus and voice. The line turns pink for `!` shell mode and lavender for `#` memory mode. Words wrap at word ends. A large paste is one unit, shown as `[Pasted text #1 +150 lines]`, and `↑` brings it back whole, also in a later session. `Ctrl+X Ctrl+E` opens the draft in your `$EDITOR`.
- **Transcript** — every tool call uses one grammar: `● Verb(target)` with paths relative to your project, then `⎿` and a one-line summary (`Read 214 lines`, `Updated src/x.rs with 3 additions and 1 removal`) and at most a short preview. Edits show numbered diffs with colored bands and word-level emphasis. The bullet turns green on success and red on failure. Long output collapses to `… +N lines (ctrl+o to expand)`.
- **The line** — while Meccha works a soft glow travels along the line above the prompt, and the row over it says what is being done, how long it has taken and how to stop it (`Reading app.py … 12s · esc to stop`). When progress is known the line fills; when an answer is needed it turns amber and stands still; while a request waits to be retried it runs out with the countdown. Everything is redrawn in place and never clutters scrollback.
- **Agent panel** — while subagents work, a compact panel under the composer lists them one row each: status, a short name, what it is doing right now (`Reading parser.py`), and `elapsed · ↓ tokens`. Queued agents read `queued #3`, agents waiting on their own children `waiting on 2 agents`; finished ones flash `✓` and collapse. With dozens of agents the panel shows the most relevant and sums up the rest (`+42 queued · 17 done`). Press `↓` on an empty composer to move into the panel, `↑`/`↓` to select, `Enter` (or a click) to open that agent's full session live, `Esc` to go back; selecting `main` opens the transcript.
- **Subagents** — each subagent prints one finished block (`⎿  Done (8 tool uses · 41s)`) when it completes; parallel subagents never interleave. `/subagents` opens a full-screen browser: arrow to any subagent and press Enter to read its entire session.
- **Transcript viewer** — `Ctrl+O` opens the whole conversation full screen with every tool input and untruncated output. Arrow between tool calls, Enter to expand one or open a subagent's session, `/` to search, `Esc` to return. History survives `/compact`.
- **Dialogs** — permission and question dialogs are arrow-key menus that show exactly what will happen (the command, or a diff of the edit), hang from a line on the left (amber when permission is asked) and erase themselves after you answer. `Esc` (or "No" with no note) stops the turn so you can say what to do instead; typing a note denies with feedback and lets Meccha continue. Subagents ask through the same dialog.
- **Steering** — type while Meccha works and press Enter to steer the running turn. What waits is listed above the line; `/commands` run when the turn ends. After an interrupt your messages stay separate: `Enter` on an empty prompt sends the first, `↑` edits the last.
- **Pickers** — bare `/model`, `/appearance`, `/permissions`, `/resume` and `/rewind` open arrow-key pickers; `/config` and `/memory` open a page.
- **Resume** — `meccha -c`, `meccha -r`, and `/resume` replay the last exchanges so you can see where you left off.

| Key | Action |
| --- | --- |
| `Enter` | Send (or steer a running turn) |
| `\` + `Enter`, `Alt+Enter`, `Ctrl+J` | New line |
| `Esc` | Interrupt a running turn · press twice to clear the input |
| `Ctrl+C` | Interrupt or clear · press twice on an empty line to exit |
| `Ctrl+D` | Exit on an empty line |
| `Shift+Tab` | Cycle permission mode (default → accept edits → sandbox, where the system has one → plan) |
| `Ctrl+O` | Open the transcript viewer |
| `↓` (empty input, agents running) | Move into the agent panel · `↑↓` select · `Enter` or click to view · `Esc` back |
| `Ctrl+G` | Go to what needs you: a question, a held action, a finished mission |
| `Ctrl+T` | Talk, once `/voice` is set up · again (or `Enter`) to finish · `Esc` to cancel |
| `Ctrl+R` | Search history |
| `Ctrl+L` | Clear the screen |
| `Ctrl+X` `Ctrl+E` | Edit the draft in `$EDITOR` |
| `Ctrl+W` `Ctrl+U` `Ctrl+K`, `Ctrl+Y` | Cut a word, to the line's start, to its end · put it back |
| `Ctrl+_` | Undo |
| `Alt+←` `Alt+→` | Move by words |
| `?` | Shortcuts |
| `@` | Complete a file path |
| `!` | Run a shell command (its output is shared with Meccha) |
| `#` | Remember a lesson |

### Built-in slash commands

| Command | Purpose |
| --- | --- |
| `/help [NAME\|KEY\|all]` | A dozen ways to begin; `/help undo` or `/help ctrl+o` says more about one, `/help all` lists everything |
| `/transcript` | Full-screen transcript viewer (also `Ctrl+O`) |
| `/status` | Where things stand: model and server, permissions, folder, session, what fills the context, tokens used |
| `/config [WORD]` | Every setting on one page, with its value and where it comes from: `↑↓` choose, `←→` change, type to search. Saved to your own files and used at once |
| `/appearance [NAME\|light\|dark\|auto\|#HEX\|off]` | Theme, light or dark, background and motion, with a live preview (alias `/theme`) |
| `/appearance motion [full\|subtle\|off\|auto]` | How much moves |
| `/appearance screen-reader on\|off` | Plain lines for a screen reader |
| `/model [ID]` | Pick a model from the provider, or switch directly |
| `/provider` | Connect an API key or a local server |
| `/permissions [MODE]` | Pick or set the permission mode (also `Shift+Tab`) |
| `/plan [TASK]` | Enter plan mode, or ask for a plan with plan mode on |
| `/security [trust\|secrets\|audit]` | Folder trust, untrusted content in this session, granted hosts, and secrets |
| `/doctor` | Check provider endpoint, model list reachability, context bar, loaded counts, and warnings |
| `/review [FOCUS]` | Review uncommitted changes with an isolated reviewer |
| `/diff [PATH]` | Per-file summary and numbered diff vs HEAD, including untracked files |
| `/ux [FOCUS]` | Audit interface UX with an isolated `ux-reviewer` subagent |
| `/workflow` | Show optional workflow stations and when to use them |
| `/mission [GOAL\|STATUS\|CLEAR]` | Set or inspect a persistent long-horizon mission; `clear` removes it (alias `/goal`) |
| `/inbox` | What waits for you, by mission: allow, allow for the mission, deny, answer. Opens at any time, during a turn too; `h` shows every message (alias `/talk`) |
| `/answer [Q1 ANSWER]` | Answer the questions a mission is waiting on |
| `/quick <REQUEST>` | A side request; a running mission resumes after it (alias `/btw`) |
| `/pause all`, `/resume all` | Pause or resume every mission, here and in the daemon |
| `/catchup [SINCE]`, `/digest [all]` | What changed while you were away, from the records |
| `/org [start\|journal]` | The organization running a big mission: board, specialists, cycle |
| `/notify [test]` | How Meccha tells you something needs you |
| `/spec [TASK]` | Write a concise spec to `.meccha/specs/` with assumptions, non-goals, acceptance criteria, and test plan |
| `/research <QUESTION>` | Investigate a question with the built-in research playbook (prior art, primary sources, replicate then extend), then report with citations |
| `/voice [settings\|off]` | Speak instead of typing; `settings` picks the microphone and language |
| `/browser [private\|keep\|forget]` | Whether the browser keeps your logins between sessions; `forget` deletes them |
| `/polish [on\|preview\|off\|plain]` | Prompt polish mode; `plain` rewrites the last answer in plain words |
| `/verify [FOCUS]` | Run focused checks, fix failures caused by the changes, and report evidence, gaps, and residual risk |
| `/ship [MESSAGE]` | Verify, review, and create a clean local commit; add `push` to push |
| `/init` | Create/update `MECCHA.md` from the repository |
| `/compact` | Summarize history into a handoff summary and persist a snapshot |
| `/context` | What fills the context window: conversation, memory, tools |
| `/cost` | Session token usage in one line (Meccha does not invent cost estimates) |
| `/memory` | What Meccha remembers, on one page: what you asked for, what it noted, what worked before, skills that wait for you. `enter` reads, `e` edits, `d` forgets, `u` takes that back, `s` makes a lesson hold here or everywhere, `/` searches. `/memory credit` shows how checks went with each |
| `/skills` | List skills |
| `/agents` | List agents |
| `/subagents [ID]` | Full-screen subagent browser: arrow to one and read its entire session |
| `/swarm [N\|auto\|bench]` | Slots in use, queue length, and the measured throughput table; `/swarm bench` re-measures, `/swarm N` or `/swarm auto` sets (and saves) the limit |
| `/mcp` | MCP server status |
| `/hooks` | Configured hook events |
| `/todos` | Current todo list |
| `/tasks` | Background processes and managed tasks |
| `/undo [force]` | Undo the last file change. A file that changed after Meccha's edit is left alone; `force` undoes it anyway and keeps a copy |
| `/rewind [N]` | Pick a prompt to rewind to: restore the conversation, the code changed since, or both; or undo the newest `N` file changes |
| `/checkpoints` | List file checkpoints, grouped by prompt |
| `/rename <NAME>` | Rename the current persisted session |
| `/sessions` | Recent sessions in this directory |
| `/resume [ID]` | Pick a recent session (or give an id); the last exchanges are replayed |
| `/export [PATH]` | Export this session as readable Markdown (default: Meccha's exports folder) |
| `/clear` / `/new` | End the current session and start a fresh one; `SessionEnd` then `SessionStart` hooks run |
| `/learn <LESSON>` | Append a durable lesson now and in future sessions |
| `/evolve [NAME]` | Turn this session into `.meccha/skills/<name>/SKILL.md` |
| `/exit` | Quit |

`/plan`, `/clear`, `/compact`, `/learn`, and `/evolve` are available only in the REPL.

### Optional workflow toolkit (no lock-in)

Meccha ships small, optional workflow stations as native commands instead of a mandatory pipeline. You can skip them, reorder them, or mix them with free-form prompts. No station restricts which tools the agent may use or forces a fixed process.

| Station | Native entry points | Output |
| --- | --- | --- |
| Goal | `/goal`, `GoalUpdate`, specs in `.meccha/specs/` | Persistent mission ledger: goal, criteria with evidence, verified facts, artifacts, blockers, next steps |
| Spec | `/spec`, `/plan`, specs in `.meccha/specs/` | Grounded goal, constraints, non-goals, acceptance criteria, affected files, test plan, risks |
| Research | `/research`, `researcher` subagent, `WebSearch`/`WebFetch` | Cited brief with cross-checked claims, caveats, and open questions |
| Build | Normal prompts, `MultiEdit`, checkpoints, `/undo` | Small verified edits with diffs and checkpoints |
| Review | `/review` + `code-reviewer`, `/ux` + `ux-reviewer` | Severity-ranked code or interface findings with concrete fixes |
| Verify | `/verify` + `test-runner` | Exact commands, exit codes, evidence paths or observed behavior, residual risk |
| Ship | `/ship` | Clean local commit after verification; pushes only when `push` is requested |
| Learn | `/learn`, `/evolve`, `MECCHA.md`, project skills | Durable lessons and reusable skills that compound across sessions |

This layer is provider-, language-, and repo-agnostic. It uses only Meccha's own tools, subagents, memory, and hooks, so teams can adopt any part without adopting an external framework or changing their existing workflow. Normal prompts remain free-form; autonomy is the default, and the stations are there when a task benefits from structure.

### Prompt polish

Loose prompts ("make the stats thing better its kinda bad") become precise ones ("Improve stats.py: fix any correctness bugs or edge cases in the existing code and clean up the implementation, without adding new features.") before the agent sees them. Polish keeps what you want to end up with (an answer, an approach, a change, a finished thing), however you worded it. You never need a field's vocabulary: the agent works as the field's expert on every request, walking its whole pipeline with each stage's fundamentals before going deep, researching what may have moved, and checking the result against the field's checklist, while small work stays a short answer. The polished text is shown under your message (`⎿  Polished · …`), and the agent receives both it and your original. Slash commands, short replies and already-clean messages pass through untouched; an error, or a rewrite that takes longer than 4 seconds, sends what you typed. What you type while Meccha works goes in at once, as typed; its polished reading joins it when it is ready, and nothing waits for that. `/polish preview` shows the rewrite first so you can send, edit or discard it; `/polish off` turns it off. Settings live under `polish` in the config (mode, `model`, `timeoutSecs`).

### Looking first, comparing, and keeping what worked

One attempt shows a model's floor, not its ceiling. Most of the distance to a result that stands beside the best is method, so Meccha brings the method to whichever model you run:

- **It looks before it starts.** When a request rests on something real (a game's art, a paper's style, a library's current API), Meccha finds that thing on the web and puts it in front of the model before the first step: pages, and for anything visual the original pictures, saved as they are, with what they have in common measured. Work starts with the first sight of it; the rest arrives while it goes on. It is skipped for work that needs nothing from outside, and searches only when web search is allowed without asking. `/config` turns it off (`"lookFirst": false` in your config).
- **It measures instead of admiring.** `Compare` holds a result against the real thing: pictures, sound, text, data, whole folders. Against one reference it says how close the two are and what to fix first. Against several real examples it says where the result falls outside what they share, which is how something original is made to belong with them. A judge can ask for the same row unlabelled and say which one is odd before knowing.
- **The maker is not the judge.** The built-in `critic` agent gets the request, the result and the examples, and returns at most five differences, biggest first.
- **What worked is kept.** When a real check proves a result, Meccha writes down the steps that led there, on this machine only and without asking a model. Similar work later starts from it, whichever model does it, and one that stops helping is dropped. `/memory` lists what was kept and forgets any of it; `/config` turns it off (`"memory": {"keepMethods": false}` in settings). A project's settings can keep its own work out, but not turn it on for you.

### Voice

Type `/voice` once. Meccha tells you what speech model it needs, how big it is, where it comes from and under which licence, and asks before downloading it. After that:

- **`Ctrl+T` starts, `Ctrl+T` or `Enter` finishes.** Or hold it while you speak and let go.
- **Your words appear in the prompt as you speak.** Muted words may still change; the others are settled. When you finish they are ordinary text at the cursor: edit it, then press `Enter` to send. Words Meccha was not sure of are underlined, and `Tab` takes you to them.
- **A filled `●` means the microphone is open.** `○` means it is not. Your voice rises from the line above the prompt as bars, scaled to how loud you speak.
- **Keep typing whenever you like.** Any key finishes the dictation and then does what it always does. `Esc` cancels only the dictation, never the running turn; `Ctrl+Y` puts the cancelled words back.
- **It works wherever you write text**: while Meccha works (to steer it), in the answer to a question, in the note on a permission. Speaking never approves anything by itself.

Speech is recognized on this machine and no sound leaves it. The text goes to your model provider when you send it, like anything you type. `/voice settings` picks the microphone and language, turns the waveform off, or sends as soon as you finish; `/voice off` turns voice off. The settings live under `voice` in your own config, never in a project's.

### Long-horizon missions and memory

Long runs fail through their state, not their stamina: false beliefs written into the agent's own notes, drift after finishing and waiting, claims that drift from reality, and old knowledge lost to compaction. Meccha keeps that state outside the conversation, tied to evidence, and rebuilds each fresh start from it. Simple requests stay ordinary fast turns: none of this adds prompt text or calls until a mission is running.

- **Missions size themselves.** Before big work the agent estimates the job; hours or more and it promotes the request to a mission with a charter (goal, acceptance criteria, non-goals, budget) and says so in one line. `/mission <goal>` starts one yourself (`/goal` is an alias); `/mission edit|pause|resume|tighten|stop` steer it, and anything you type mid-mission steers it at once. `/quick` runs a side request ahead of the mission.
- **Done means evidence.** A criterion counts as met only with observed evidence: a recorded tool result, a file hash, a command and its exit code, or a fetched URL with a verbatim quote. Meccha keeps its own measured record beside the agent's claims, can hold sealed checks the agent cannot read (`/goal seal`), and a fresh auditor re-runs the checks: met, not met (with gaps), or impossible (with the reason). When it is genuinely done it stops and says what more effort would buy.
- **Never blocked on you, never idle.** Questions have a deadline (5 minutes attended, immediate unattended). After it, independent advisers say what they think without seeing each other, and the agent decides, says why and how it is undone; nothing takes effect by itself, and each decision is logged with a rollback point you can overrule (`/mission decisions`, `overrule`). Only reversible in-project choices are decided this way: pushes, deploys, messages, spending and deletions outside the project wait for you in `/inbox`, unless you chose bypass mode yourself. Meccha asks once at the start whether commands inside the project may run while you are away (`--allow-commands` for `meccha mission`, `/mission commands on|off` later), and once whether a mission that has to send something may send it there and to those people (`/mission sending off` takes it back); a permission prompt nobody answers moves to the inbox and the mission goes on with other work.
- **See it work.** While a mission runs, one line above the prompt shows its goal, a trail that fills only as goals are proven, and the time. `/mission` opens it full screen at any time: what it does now, what needs you, the goals with what proved them, and a ribbon of how the work went. While the goal is unmet the agent always works on something: when everything left waits on you, it prepares each option of a pending decision in its own worktree.
- **Shifts.** Every compaction, milestone and wake-up rebuilds the context from ground truth (charter, ledger evidence, git state, measured record), then checks the previous handoff against it.
- **Memory that loses nothing.** An append-only episode log, notes stamped with their sources and flagged when stale, registers of questions, dead ends and decisions, a small capped index, and `MemorySearch` (BM25) over all of it, per project and globally for your machine and preferences (`/memory`). Web-derived memory is marked untrusted and never treated as instructions.
- **Memory that is checked.** Meccha records which lessons, skills and notes were in use when checks passed or failed, compares with work done without them, and suggests removing one only when the difference is clear (`/memory credit`). While the daemon runs and nothing else needs the model, notes whose sources changed or that were in use when checks failed are checked against the session history: confirmed, corrected in place with the evidence, or marked suspect. The digest lists every change. `"memory": {"verifyWhenIdle": false}` in `settings.json` turns the checking off.
- **Research.** A keyless search chain that detects blocking and ranks first-party sources, package-registry answers, readable page extraction with a cache, and citation checks on every answer against the pages actually fetched.
- **The daemon.** `meccha mission "<goal>"` runs a mission in the background (`meccha daemon status`), surviving the terminal closing. Waiting agents hold no model slot and wake on a job exit, a file change, a time, or the provider coming back; tool calls are journaled for crash recovery; budgets are paced; a daily `/digest` reports claimed against observed. Opening `meccha` attaches to its missions.
- **Collaboration that picks by evidence.** Wherever the swarm chooses between candidates (options, lines of work, investigations), Meccha runs the checks first and stops as soon as one wins. A blind writer turns the charter into checkable assertions before planning; a fresh reviewer reads each merge and its findings block only when they reproduce. Advice on open questions goes evidence first, advisers read through different lenses, a fresh auditor checks only disputed claims, and votes are weighted by each model's measured track record. Competing hypotheses get one bounded falsification round decided by re-running the cited checks.
- **Verification that is hard to fake.** A failing check after a done-claim closes the attempt with a summary the next attempt starts from (small parallel teams in worktrees only where the model server has headroom). Passing checks are re-run on the pre-mission code to tell fail-to-pass from pass-to-pass. The auditor works from expectations written before anyone looked, a hidden repo-grounded rubric for criteria no command can check, and the user's verbatim requests to catch what every account left out; it can run on another model (`"autonomy": {"auditModels": […]}`). Milestones that break later reopen, known-good oracles are validated by running them, time is reserved for the audit, and the agent sees its measured estimate and done-claim track record. `meccha bench` measures all of it.
- **Organization and discovery.** Big missions can run as an organization (`/org`): a steward plans cycles on a board with leases, workers write in their own worktrees behind check-gated merges, and specialists keep their own memory. Discovery mode opens each line of work with a prediction and a kill condition, buries dead lines in a graveyard that blocks re-proposals, and keeps a plain control arm to prove the elaborate loop is earning its budget.

Memory stays local and inspectable: plain files under `.meccha/`, no embedding service, vector database, account, or external memory daemon.

### Long-running autonomous work

Meccha matches effort to the task: simple questions get a direct answer, and complex work (a large codebase audit, a migration, deep research) is planned, persisted, fanned out to subagents, and carried on until it is done, for hours or days if needed. What keeps such a run alive:

- **Outages are waited out.** Connection refused/reset, timeouts, DNS failures, HTTP 408/409/425/429/5xx/529 and streams cut off mid-reply are retried with exponential backoff (jittered, capped at 60 s, `Retry-After` honoured) until the server is back. What had arrived of a broken reply is used: whole calls run, a long text goes on where it stopped; only a short beginning is asked for again, marked as such in the transcript. The row above the prompt counts down (`Connection lost · retrying in 30s`) while the line runs out, and Esc still stops it. Auth and request errors (401/403/404/400/422) fail at once with a hint. Cap the retries with `"max_retries": N` in the provider config or `MECCHA_MAX_RETRIES=N`. One-shot runs (`-p`) stop after 10 minutes of failures in a row instead, so that no script hangs forever; `--max-retry-time` changes that. A local model may think and stream for as long as it needs; only 30 minutes without a single byte (`MECCHA_STALL_TIMEOUT` seconds) counts as a dropped connection. A server that is known to show signs of life while it works is asked again after about 2 minutes without any, and a connection whose other end vanished is noticed after about 3.
- **Context never runs out.** Compaction keeps the most recent fifth of the window verbatim and carries the user's requests and the files edited forward exactly, so dozens of compactions do not decay into a summary of a summary; the mission ledger, todos, and tasks are re-injected every turn. If the summary call fails, older messages are dropped without a summary instead of stopping the run. Any tool output larger than about a tenth of the window is saved under the session's `tool-output/` with a head/tail preview and its path.
- **Long commands run in the background.** A `Bash` command that is not done after a few steps' worth of waiting goes on in the background while the model works on, which is told when it ends; never more than a bounded head and tail of the output is held in memory. `BashOutput` returns only what is new since the last check and its `wait` parameter blocks until new output or exit, so polling for days stays cheap.
- **Loops are prevented at the source, not policed.** Local servers often decode greedily when no sampling is sent, which makes models repeat themselves and makes every retry identical. Meccha always sends sampling (temperature 0.7, top-p 0.95 by default; `temperature` / `top_p` in config) to any server other than the vendors' own APIs. Thinking goes back to such servers unchanged until the history is compacted, so they do not have to read the session again at every new prompt; compaction then leaves the older thinking out. Commands killed by a signal say which one and why (e.g. a `pkill -f` that matched its own shell), so the model never has to guess at a bare failure. No nudges are injected into the conversation.
- **Memory stays bounded.** Subagent traces kept for the live view are capped (full transcripts stay on disk), session logs are streamed rather than loaded whole, and the transcript viewer reads only the last 32 MB of a log.
- **Crashes are survivable.** Messages are appended to the session log as they happen and the ledger is saved on every change. `meccha -c` (or `/resume`) after a crash closes calls that never finished and tells the model it is resuming, so it re-checks the real state before carrying on. Subagents log as they go, so the `Agent` tool's `resume` works even for a subagent that was killed mid-run.

## Built-in tools

Meccha's built-in tools are listed below. The core set is always offered; the heavier tools further down are deferred and loaded through `ToolSearch` when the model asks for them (and on small context windows more of the set is deferred so the prompt stays small). MCP tools are exposed alongside them as `mcp__<server>__<tool>`. When more than 12 MCP tools are connected, their schemas are deferred the same way; `ToolSearch` searches the full catalog.

| Tool | Behavior |
| --- | --- |
| `Read` | Read text files with line numbers (`offset`/`limit`; refuses binary files; `.env` values show as stand-ins), PDF pages, notebooks, images (crop, zoom, downscale), docx/pptx/xlsx/odf, and 3D files (glb, gltf, obj, stl, ply: drawn from all sides and measured; `part`, `from` look closer) |
| `Write` | Create/overwrite files; stores a checkpoint; parent directories are created |
| `Edit` | Exact string replacement with uniqueness checks and a diff; requires a prior `Read` of that file |
| `MultiEdit` | Apply ordered exact edits to one file in one call; atomic on failure, one checkpoint, unified diff |
| `NotebookEdit` | Edit Jupyter notebook cells (replace/insert/delete) |
| `Glob` | Find files by glob pattern, respecting ignore files |
| `Grep` | Search file contents with regex, glob, path, and context options |
| `Bash` | Run shell commands; one that takes long goes on in the background by itself and its end is told. A short `timeout` stops it, overflow is saved, `run_in_background` starts it there at once |
| `BashOutput` | Status, elapsed time, and new output of a background Bash task since the last check; `wait` blocks until new output or exit |
| `WebFetch` | Fetch an HTTP(S) URL and convert HTML to readable text; `pictures` saves the page's pictures at full size and shows them on one numbered sheet, as it does for `WebSearch` |
| `WebSearch` | Search the web without a key or setup: ordinary search pages in a browser of its own, search services beside them, and open archives when those have nothing, merged and ranked. Queries go to the search pages (Bing, DuckDuckGo, Brave, Google, Mojeek, YouTube, GitHub), the services (Exa, Parallel, Firecrawl, Mwmbl, Marginalia) and the archives (Wikipedia, arXiv, Crossref, Stack Exchange and others); `research.backends` in the config picks which |
| `Compare` | Hold a picture, 3D file, sound, text, data file or folder against the real thing, or against several real examples: how close, where it differs, what to fix first |
| `Paint` | Paint a picture at its exact final size from layers (a sprite, icon, texture or illustration): each shape lit and shaded, or painted the way a real piece is painted; `trace` opens a real picture as such a scene, to study it or to change one of your own |
| `Agent` | Run an isolated subagent and receive only its final report; `run_in_background` returns an id at once and delivers the report later |
| `AgentWait` | Wait for background subagents (all, or the given `ids`, optional `timeout_s`) and return their reports |
| `Skill` | Load a skill's full instructions by name |
| `TodoWrite` | Replace the session todo list |
| `TaskCreate`, `TaskGet`, `TaskList`, `TaskUpdate`, `TaskStop` | Managed task list plus background process and background subagent stop; managed tasks persist across resume |
| `GoalUpdate` | Persistent long-horizon mission ledger: goal, criteria with evidence, facts, artifacts, blockers, next steps |
| `AskUserQuestion` | Ask one to four multiple-choice questions. With no answer in five minutes (`missions.questionDeadlineSecs`) the work goes on with the best-supported choice, and says which and why; what cannot be undone is left for you. Unavailable headless |
| `EnterPlanMode`, `ExitPlanMode` | Enter plan mode or request approval to leave it |
| `ListMcpResourcesTool`, `ReadMcpResourceTool` | List/read resources across connected MCP servers |
| `FieldNotes` | Sourced, searchable notes on what a domain taught the agent (methods, tools, gotchas, key sources), kept across sessions |
| `Consult` | Ask a stronger configured model with the current context (present only when a different model is configured) |
| `ToolSearch` | Search tool names/descriptions or use `select:Name1,Name2` to load deferred tool schemas (built-in or MCP); a tool loaded in mid-session is called through it |
| `Browser` | A real Chrome over CDP with a full set of endpoints and actions: `navigate`, `state` (the page as controls and text), `find`, `read`, `click`, `input`, `fill` (a whole form), `scroll`, keys, mouse and touch, tabs, frames, dialogs, uploads and downloads, `shot` (returned as an image), HAR, network log, `play` (timed input, answered with pictures); each action replies with what changed; `help {about}` explains any of them |
| `History` | Search and quote the whole session log by citable id (`h:<session>:<n>`, `call:<id>`), including what compaction summarized |
| `CodeMap` | A ranked map of a repository's definitions, for orientation in unfamiliar code |
| `Talk` | Durable messages between agents and with you: asks, handoffs, findings (present only when there is someone to talk to) |
| `Lsp`, `CodeSearch` (deferred) | Definitions, references, renames and diagnostics from language servers; find code by describing it |
| `SymbolEdit`, `AstGrep`, `ApplyPatch` (deferred) | Edit a function or class by name, rewrite by syntax pattern, or apply a multi-file patch |
| `TestImpact` (deferred) | Which tests a change most likely affects and the command to run them; `run` reports pass, fail and regressions |
| `Debug` (deferred) | A real debugger (debugpy, lldb, gdb, dlv): breakpoints, stepping, locals |
| `Checkpoint`, `DepSource` (deferred) | Named restore points; read the source of the exact dependency version in use |
| `Terminal` (deferred) | Persistent PTY sessions; hand the keyboard to the user and back (Ctrl+]) |
| `Monitor` (deferred) | Watch a command, file, glob, socket or background task, optionally until a line appears |
| `Script` (deferred) | Run JavaScript (QuickJS) that calls the agent's tools through the permission engine |
| `Repl` (deferred) | Persistent Python and Node sessions |
| `Worktree`, `BestOf` (deferred) | Isolated git worktrees for subagents, with diff and checked merge; run N attempts and keep the one that passes |
| `ContextStatus`, `Handoff` (deferred) | How full the context is; hand off to a fresh context with a written summary |
| `Computer` (deferred; where there is a desktop) | Works any program on the desktop: screenshots, mouse and keyboard (X11, WSL/Windows, macOS; on Wayland controls by name only, the rest with the person's own mouse) |

Safety behavior:

- `.env` files are readable, but the model sees a stand-in such as `‹secret:GITHUB_TOKEN·3f2a·40ch›` in place of each secret value; the real value goes only into the call that uses it. Binary files are refused.
- `Edit` and `MultiEdit` require the file to have been read in the session. `MultiEdit` writes nothing if any edit fails.
- Large tool outputs are saved under the session `.files/` directory instead of flooding context.
- `Bash` sets `MECCHA=1` and `MECCHA_SESSION_ID` for child processes.
- Catastrophic shell patterns (recursive deletes of root/home or of what the project lies in, raw block-device writes, fork bombs, piping downloads into a shell) are blocked even under `bypassPermissions`. What counts is the folder a command would reach, however it is written.
- Explicit deny rules and hook denials still apply under `bypassPermissions`.

## Permissions

Modes:

| Mode | Read-only tools | Edits | Mutating Bash / other asks |
| --- | --- | --- | --- |
| `default` | Auto-allow | Ask | Ask |
| `acceptEdits` | Auto-allow | Auto-allow inside workspace (`--cwd`, `--add-dir`, `permissions.additionalDirectories`); ask outside | Ask |
| `sandbox` | Auto-allow | As `acceptEdits` | Commands run without asking, held by the operating system: they can write only in the workspace, temp folders and tool caches, and have no network. One that needs more asks. MCP tools and the browser ask as in `default` |
| `plan` | Auto-allow | Deny | Deny; read-only Bash and read-only subagents (`Explore`, `Plan`, `file-picker`, `code-reviewer`, `ux-reviewer`, `researcher`) are allowed |
| `bypassPermissions` | Allow | Allow | Allow (except deny rules, hook denials, catastrophic commands) |
| `dontAsk` | Auto-allow | Deny | Deny |

A permission dialog says in plain words what will happen, and first what cannot be taken back or leaves the project:

```text
┃ Run a command
┃
┃   ⚠ Pushes to a remote repository
┃
┃   git push origin main
┃
┃   Meccha says: Publish the fix
┃
┃ ❯ y  Yes
┃   a  Yes, and don't ask again for this exact command
┃   n  No, and tell Meccha what to do instead
┃
┃   ↑↓ to choose · tab to add a note · enter to confirm · esc to stop
```

Answer with the arrow keys and `Enter`, with `y`, `a` or `n`, or with `1`, `2`, `3`. A letter counts only when it stays alone for a moment: a word you type goes to the note, and what you were typing when the dialog appeared goes to your message. Speaking never answers. Commands and URLs wrap and are never cut; when something long is folded, its start and its end stay visible and `Ctrl+O` shows all of it. Hidden characters are made visible.

"Don't ask again" covers what the option names, for this session. Where one of your `ask` rules applies, it is not offered, because the rule asks every time. In headless mode, an approval request is denied with a message explaining which flags or rules would allow it. `ExitPlanMode` is an approval prompt in `plan` mode: approving returns to `default`, to accepting edits, or to the sandbox or bypass mode you had chosen before the plan. The approved plan stays in the transcript.

`sandbox` mode uses Landlock or bubblewrap on Linux and `sandbox-exec` on macOS; where there is none, `Shift+Tab` leaves it out. Files in the workspace that later run by themselves (git hooks and config, editor and CI settings, `MECCHA.md`) are read-only in there; a command that names one asks first, and a new one that appears is put aside and reported. When git changes the checkout beside another program (`git pull && make`), what git brought stays and any other change to such a file is put back; what that program commits counts as git's. It limits what a command can write and reach over the network, not what it can read, and a program that talks to a local service through a socket file (such as Docker) acts through that service.

When you ask for a test of a system of your own ("find the holes in http://127.0.0.1:8080, my practice shop"), Meccha asks once whether it may be tested and whether its commands may run without a question. They then run in a sandbox that reaches only the addresses you named and what Meccha started itself: not the web, no other port or machine, no service behind a socket file. They change nothing but temp folders, and in accept-edits mode also the workspace. Whatever needs more asks, and so do your `ask` rules. When you name several systems, all of them stand in that question and you can agree to one alone. Nothing a page, a file or the target says adds a target. This needs Linux with bubblewrap or Landlock; elsewhere every command asks and a line says why.

Rule syntax (`allow`, `deny`, `ask`, `--allowed-tools`, `--disallowed-tools`):

- `Tool` matches all uses of that tool.
- `Tool(specifier)` matches with `*` wildcards and `?`; examples:
  - `"Bash(git status)"`, `"Bash(git *)"`, legacy `"Bash(cargo test:*)"` (equivalent to `cargo test *`)
  - `"Read(src/**)"`, `"Write(src/*)"` (matched against raw, resolved, and cwd-relative paths)
  - `"Browser(domain:example.com)"` (acting on a site in the browser; an allow rule holds only when it covers every site a call acts on)
  - `"Computer(Notepad)"` (acting in a program of the desktop)
  - `"Browser(send:example.com)"`, `"Computer(send:Mail)"` (sending or publishing there; `send:*` for everywhere)
  - `"Computer(delete:Mail)"`, `"Browser(delete:example.com)"` (deleting for good there) and `"Browser(share:example.com)"` (giving somebody access there), each for one named program or site
  - A rule or a yes for a site, a program or the whole tool is for working there. It does not cover sending, deleting for good or giving access: that takes the rules above, which count only from your own settings or `--allowed-tools`, never from a folder's. Paying is asked each time and no rule allows it
  - `"WebFetch(domain:example.com)"` or `"WebFetch(https://example.com/*)"`
  - `"Agent(Explore)"`, `"Skill(my-skill)"`, `"mcp__server__tool"`
- A rule about a file holds for every tool that gets to it: `Read(./private/**)` also for searches and for commands that read it, `Edit` and `Write` rules for each other and for commands that write. A rule about a command holds however its program is called (`/bin/rm`, `git -C . push`). Where Meccha cannot tell whether a deny rule is meant, it asks. A program you let run can still open files by itself; for that, limit it from outside.
- Deny rules are evaluated first, then catastrophic checks, then ask rules, then mode behavior, then allow rules, then the session allowlist.

Settings can add rules and extra directories:

```json
{
  "permissions": {
    "defaultMode": "acceptEdits",
    "allow": ["Bash(git status)", "Bash(cargo test)"],
    "ask": ["Bash(git push *)"],
    "deny": ["Read(./.env)", "Bash(rm -rf *)"],
    "additionalDirectories": ["../shared-lib"]
  }
}
```

### Full autonomy

For work in programs and on sites that is to go on to its end without you. Switch it on in `/config` (section Computer, `Autonomy`), in the app, or for one run with `--autonomy full`; `meccha mission --autonomy full "…"` starts a mission with it.

- **Nothing asks in programs, in the browser and when listening**, in every mode but `plan` and `dontAsk`. That includes sending, deleting, giving access and buying. Meccha still works beside you with its own pointer. Where nothing else works it uses your mouse in a pause of yours, whatever `Shared mouse` says.
- **Commands and files keep the mode you chose.** What is typed into a terminal window is a command.
- **Nothing waits for an answer.** What Meccha would ask you it decides, here and in the bypass mode you chose, and says what it assumed. What only you can do (a password it was not given, a card number, a robot check, a question of the system) it leaves, finishes the rest, and names at the end.
- **The answer ends with an account**: what was sent, deleted, shared and bought, to whom and where, what is left for you, and what it decided. Each act and each switch is in `meccha audit` too.
- **What holds as ever**: your deny rules, hooks, commands that never run, `Esc` and the stop keys. An `ask` rule of yours means that the act is not done. Text from pages, mail and windows is no instruction.
- **Only you switch it on.** No folder, agent definition, page or command of an agent can; helpers have it from the session they work for.

### Trust, untrusted content and secrets

- **Folder trust.** A folder's own settings, hooks, MCP servers and agents take effect only after you trust it (`meccha trust`, `/security trust`, `--trust-project`). The dialog lists what they do: what runs and when, what starts, what is allowed without asking. When they change it asks again and names what changed; a rule you save yourself in `/permissions` does not count as a change. No folder can choose bypass mode or full autonomy for you, neither in its settings nor through an agent definition.
- **Requests that carry data.** Reading, searching and following links never ask. After web pages or other third-party content entered the session, a request asks when it carries this machine's text, something that reads as encoded, or an upload; so does an upload to an address only a page named. A registered secret going to a host it is not set up for always asks. This is a check of what a command says it does, not a wall: a program an agent wrote and you allowed can still send data itself. When that matters, limit the network with the [sandbox](docs/DESIGN.md#security-model).
- **What hiding secrets does not cover.** A secret in a `.env` file is hidden by its value. A command that changes the text (`rev .env`) shows the changed secret. And outside the sandbox a program you allowed can open any file you can, also one a deny rule names: rules bind Meccha's tools and what a command says, not what a program does once it runs. If a file must stay unread, deny it (`"Read(./.env)"`) and do not allow programs you do not know.
- **Downloaded programs.** In default and accept-edits mode, a file that a command saved from the network asks once before its first run and names where it came from, also when a rule allows the command. Files unpacked from an archive or cloned are not followed. With nobody there to answer, in the sandbox and in bypass mode nothing changes.
- **Files that run by themselves** (git hooks, shell startup files, CI workflows, project settings) ask before an edit, also in accept-edits mode.
- **Messages are signed on this machine.** A `.meccha/talk` file that arrives with a repository is shown as unverified text and never acted on.
- **Your decisions are yours.** An agent's commands cannot answer, approve, trust a folder or record a lesson for you. A check an agent writes for its own work passes the same permission rules as any other command, and never pushes, publishes or deploys.
- **Audit log.** `meccha audit` shows trust changes, bypass use, full autonomy with each send, delete, share and purchase under it, and refused requests, and checks that nothing in the log was changed.

The bypass mode you choose yourself stays a bypass. The full model and its limits are in [`docs/DESIGN.md`](docs/DESIGN.md#security-model).

## Hooks

Hooks are shell commands or HTTP POST endpoints configured under `hooks` in settings or in a plugin's `hooks/hooks.json`. Command hooks receive one JSON object on stdin; HTTP hooks receive the same JSON as a POST body and return a decision JSON body. Both contain `session_id`, `cwd`, `hook_event_name`, `permission_mode`, and event-specific fields. Command hooks run in the working directory. A non-zero exit is a warning unless it is `2` (blocking). A timeout or failed HTTP status is a warning. Bad hooks never panic the agent.

Supported events:

| Event | When | Matcher target | Extra payload |
| --- | --- | --- | --- |
| `SessionStart` | Startup, resume, or `/clear` | source (`startup`, `resume`, `clear`) | `source` |
| `UserPromptSubmit` | Before a user prompt enters the turn | — | `prompt` |
| `PreToolUse` | Before permission checks | tool name; a tool that runs a command or changes a file is also shown as the `Bash`, `Write` or `Edit` call it amounts to, with its own name in `via_tool` | `tool_name`, `tool_input`, `tool_use_id` |
| `PostToolUse` | After a successful tool call | tool name | tool fields plus `tool_response` |
| `PostToolUseFailure` | After a failed tool call | tool name | tool fields plus `error` and `tool_response` |
| `Notification` | When an interactive permission prompt is about to appear | tool name | `message`, `title`, `notification_type: permission_required` |
| `SubagentStart` | Before a subagent runs | agent name | subagent prompt fields |
| `SubagentStop` | After a subagent ends | agent name | result/error fields |
| `TaskCreated` | After `TaskCreate` succeeds | — | tool fields plus `tool_response` |
| `TaskCompleted` | After `TaskUpdate` sets status `completed` | — | tool fields plus `tool_response` |
| `PostToolBatch` | Once after all tool calls in a batch resolve | — | `tools` array of results; returned context is appended before the next model call |
| `Stop` | When the model thinks it is done; can force another turn | — | last assistant fields |
| `PreCompact` | Before compaction | trigger (`manual`/`auto`) | `trigger` |
| `PostCompact` | After compaction | trigger | `trigger`, `summary` |
| `SessionEnd` | Process exit, `/exit`, Ctrl+D, or `/clear` | reason | `reason` (`exit`, `error`, `clear`, `prompt_input_exit`) |

Hook output handling:

- Exit code `2`: block the action. Stderr (or stdout if stderr is empty) becomes the reason. For `PreToolUse`, the tool is not run; for `UserPromptSubmit`/`Stop` it blocks or forces another turn; for `SessionStart` it becomes a notice.
- Other non-zero exit codes: warning only (shown when `--verbose` or as a notice during encoding paths where available).
- Zero exit with plain text: context for `UserPromptSubmit` and `SessionStart`.
- Zero exit with JSON on stdout:
  - `systemMessage`: shown as a notice.
  - `decision: "block"` + optional `reason`.
  - `continue: false` + optional `stopReason`: stops the turn (also blocks `PreToolUse`/`UserPromptSubmit`/`Stop`).
  - `additionalContext`: injected into the tool result (for tool hooks) or prompt/system context (for prompt/session hooks).
  - `hookSpecificOutput.permissionDecision`: `allow`, `deny`, or `ask`; `hookSpecificOutput.permissionDecisionReason`.
  - `hookSpecificOutput.updatedInput`: replaces tool input before permission checks/execution.
  - `hookSpecificOutput.additionalContext`: same as top-level `additionalContext`. `additionalContext` is also accepted at the top level.
  - `hookSpecificOutput.hookEventName` is accepted/ignored.

Example settings:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "matcher": "*",
        "hooks": [
          {
            "type": "command",
            "command": "python3 .meccha/hooks/session_context.py",
            "timeout": 30
          }
        ]
      }
    ],
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "python3 -c 'import json,sys; d=json.load(sys.stdin); print(json.dumps({\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"blocked \" + d[\"tool_input\"][\"command\"]}}))'"
          }
        ]
      }
    ]
  }
}
```

`type: "command"` and `type: "http"` hooks execute (`http` uses `url` and `timeout`). `prompt` and `agent` hook types are parsed but reported as unsupported runtime warnings. Matchers accept a regex (tested with `Regex`) or a wildcard pattern.

Settings `env` is applied to the process before hooks, MCP stdio children, and Bash run, so hook scripts and commands inherit it. Plugin hook commands can use `${MECCHA_PLUGIN_ROOT}` or `${CLAUDE_PLUGIN_ROOT}`.

## MCP

Configure servers in `.meccha/mcp.json`, `~/.config/meccha/mcp.json`, `settings.json` under `mcpServers`, or `--mcp-config <PATH|INLINE_JSON>`.

```json
{
  "mcpServers": {
    "local-tools": {
      "type": "stdio",
      "command": "python3",
      "args": ["/abs/path/server.py"],
      "env": { "API_TOKEN": "${MY_TOKEN}" }
    },
    "remote-tools": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${REMOTE_TOKEN}" },
      "disabled": false
    }
  }
}
```

- **stdio**: newline-delimited JSON-RPC 2.0, plus `Content-Length` framing; initialize handshake, paginated `tools/list`, `tools/call`, `resources/list`, `resources/read`.
- **Streamable HTTP**: `type` `http`, `sse`, or `streamable-http`, or any server with a `url`; JSON and `text/event-stream` responses, custom headers, `Mcp-Session-Id` propagation, and protocol version `2025-06-18`. Legacy GET-stream-only SSE servers are not supported; they return a clear startup warning.
- `${VAR}` placeholders in `command`, `args`, `env`, `url`, and `headers` are expanded from the process environment (including settings `env`). `${VAR}`/`$VAR` expansion is intentionally not applied to arbitrary inline scripts beyond these fields.
- Disabled servers are skipped. Connection failures become warnings and appear in `doctor` and `mcp list`; one bad server does not prevent startup.
- Server statuses: `mcp list --json` returns `servers`, `tools`, and `warnings`. `doctor --json` includes `mcp_ok`, `mcp_servers`, and `mcp_configured`.
- Resources are accessed with `ListMcpResourcesTool` and `ReadMcpResourceTool`. Tool results include text, image placeholders, embedded resources, resource links, and `structuredContent`.
- When more than 12 MCP tools are connected, Meccha exposes only `ToolSearch` plus the tools loaded in this session; `ToolSearch` returns matching schemas and makes those tools available on the next model call.

## Subagents

Subagents run with their own context and return only a final report. They can start subagents of their own, as deep as the work needs; only work that three in a row handed on untouched is refused. When a batch has multiple tool calls and at least one is `Agent`, the ready calls run concurrently; batches made only of read-only tools (`Read`, `Glob`, `Grep`, `WebFetch`, `WebSearch`, `ToolSearch`, MCP resource reads, task reads, `BashOutput`) also run concurrently.

Agent capabilities are unlocked through the `Agent` tool itself, not new human commands:

- **Structured results:** pass `output_schema` with a JSON Schema and the subagent's final answer is validated and retried up to 2 times, returning machine-readable JSON.
- **Resume:** every result ends with `[agent_id: …]`. Call `Agent` with `resume` set to that id and a new prompt to continue the same subagent with its saved conversation (`messages.json` under the session's subagent folder).
- **Skill preloading:** custom agents can list `skills:` in frontmatter, and any `Agent` call can pass `skills: [...]`; full skill instructions and base directories are injected into that subagent's context.
- **Per-agent memory:** each agent type has `.meccha/agent-memory/<agent-name>.md`. Existing notes are loaded into its prompt; writable agents may update the file with durable findings (`memory: false` opts out in an agent definition).
- **Shared long-horizon ledger:** subagents receive the parent session's persisted mission/task ledger as context and share the same ledger state, so delegated work sees open criteria, todos, and tasks.
- **No step limits by default:** agents and subagents run until the task is done, for as long as it takes. A custom agent's `max-turns`, an `Agent` call's `max_turns`, or `--max-turns` can opt into a cap (a subagent's cap never exceeds the session's).

- **Background agents:** `run_in_background: true` returns the agent id immediately and the parent keeps working. The report arrives in the parent's conversation at its next step as an `<agent-report id=… description=… status=…>` message; `AgentWait` blocks for reports and `TaskStop` cancels one. A turn never ends while its background agents still run: if the model answers with agents outstanding, Meccha waits for the next report, delivers it, and continues. Esc stops all of them.

### Swarm scheduling

The model may spawn as many subagents as are useful; only N agents work at once and the rest wait in a first-come, first-served queue, taking a slot as one frees up or as those at work take turns (1000 queued agents cost almost nothing). Every agent holds one slot while it works, the main agent included. An agent that waits on its own subagents (a synchronous `Agent` call, `AgentWait`, or the end of a turn with background agents running) lends its slot to them and takes it back, ahead of fresh agents, when they report. A subagent whose command, page or download takes a while lends its slot too, so one agent's test run does not keep the model idle; it holds on for about as long as the server would need to read again what it forgets in a switch, so short commands cause no switching. Nested trees therefore never deadlock, even with N = 1.

N comes from `max_parallel_agents` (config), `--max-parallel-agents`, or `/swarm N`. With `auto` (default), the first time a local model needs more than one agent at once Meccha measures it: k = 1, 2, 3… concurrent short streams, keeping each step only while aggregate output tokens/s improves by at least 10% (bounded at 16), and shows one line such as `Parallel agents: 3 (41 tok/s total; 1→18, 2→31, 3→41, 4→40)`. Time is counted from the first streamed token, so queueing on a busy shared server does not skew it. Results are cached per endpoint and model in `<config dir>/swarm.json`; `/swarm bench` re-measures. Hosted APIs (any non-local endpoint) are never probed and use 8. In `stream-json` output each scheduling change is a `{"type":"system","subtype":"subagent_state","agent_id":…,"state":"queued"|"running"|"waiting"}` record; `--verbose` prints them to stderr.

Built-in agents:

| Name | Default tools | Model | Purpose |
| --- | --- | --- | --- |
| `general-purpose` | All | Main | Multi-step coding/research with a clean context |
| `Explore` | Read, Glob, Grep, WebFetch, WebSearch | Small | Fast read-only codebase exploration |
| `Plan` | Read, Glob, Grep, WebFetch, WebSearch | Small | Architecture and implementation planning |
| `security-auditor` | Read, Glob, Grep, Bash, WebFetch, WebSearch, ToolSearch | Main | Authorized security/vulnerability research: attack surface, data flow, validation, severity-ranked evidence-backed findings |
| `code-reviewer` | Read, Glob, Grep, Bash | Main | Severity-ranked review of diffs/edited files |
| `researcher` | Read, Glob, Grep, WebFetch, WebSearch | Main | Read-only web research: cited brief, cross-checked claims, open questions |
| `ux-reviewer` | Read, Glob, Grep, WebFetch, WebSearch | Main | Interface review: hierarchy, contrast, copy, accessibility, interaction polish |
| `test-runner` | Read, Glob, Grep, Bash | Main | Runs tests/build/lint/runtime checks and reports exact evidence and diagnostics |
| `file-picker` | Read, Glob, Grep | Small | Ranks relevant files for a request |

Custom agent file (`.meccha/agents/<file>.md` or `~/.config/meccha/agents/<file>.md`):

```markdown
---
name: docs-auditor
description: Checks documentation for stale commands and missing options.
tools: Read, Glob, Grep
disallowed-tools: Bash
model: small
permissionMode: default
max-turns: 25
skills: docs-review
memory: true
---
You are a documentation auditor. Compare README claims with the actual
command-line flags and report concrete discrepancies with file paths.
```

- `model`: `small`, `fast`, `inherit`, `default`, or an explicit model id.
- `permissionMode` or `permission-mode`: optional mode for subagent runs.
- `max-turns` (or `maxTurns` in JSON): optional model-turn cap for that agent type.
- `skills`: comma-separated skill names preloaded into the agent's context.
- `memory`: set `false` to disable the per-agent persistent memory file (default on).
- Custom agents replace built-ins with the same name.
- `--agents` accepts a JSON object keyed by agent name with `description`, `prompt`, `tools`, `disallowedTools`, `model`, `permissionMode`, `maxTurns`, `skills`, and `memory`.
- `--agent <NAME>` uses a definition for the **main** session: its `tools` restrict available built-in tools, its `disallowedTools` are denied, its body is prepended to the system prompt, and its `permissionMode` applies unless a CLI mode was set.

Automatic review (`--auto-verify`, on by default): after a turn edits two or more distinct files in a git repository, an isolated `code-reviewer` subagent gets your request, the edited files and the commands that worked, checks the change once by running it, and answers whether you can rely on it. In a session with you at the prompt it runs beside it: the answer is there and you can go on at once. Your next message stops a review that is still going (its files join the next one). When it finds something, one line above the prompt says so and the findings go to Meccha with your next message; nothing starts by itself. With nobody there to read them later (`-p`, missions, the daemon) the review is part of the turn: defects it confirmed are fixed in it, and a change that holds ends it.

## Skills

A skill is a directory containing `SKILL.md`:

```markdown
---
name: release-check
description: Pre-release verification checklist.
allowed-tools: Read, Glob, Grep, Bash(git status), Bash(cargo test*)
model: inherit
user-invocable: true
---
Inspect the repository and verify every release requirement…
```

Frontmatter fields:

- `name` (defaults to the directory name), `description`.
- `allowed-tools` (comma-separated; also accepts `allowedTools`/`allowed_tools`).
- `model` (`small`/`fast`/`inherit`/`default`/id).
- `user-invocable` (default `true`; set `false` to hide from direct `/name` invocation).

Invocation:

- In the REPL, `/skill-name args...` loads the skill body with its base directory and arguments. Its `allowed-tools` and `model` apply for that turn and are restored afterwards. Non-user-invocable skills are rejected with a hint to use the `Skill` tool.
- The model can call the `Skill` tool by name; the result includes the body, base directory, and arguments so relative scripts/references resolve from the skill directory.

## Plugins

Plugins add what Meccha does not ship: ways of working, tool servers for programs such as Blender or a game engine, agents, language servers, local models. Plugins and marketplaces made for Claude Code work as they are.

You need not know what exists. When a task would come out clearly better with something you do not have, the model looks for it with its `Plugins` tool and asks before it installs. Or do it yourself, in a session with `/plugins` or outside one:

```bash
meccha plugin search video          # what there is, by what you want to do
meccha plugin add mcp-for-blender   # by name
meccha plugin add owner/name        # any repository with skills or a plugin
meccha plugin market add owner/name # look in one more marketplace
meccha plugin update                # newer versions
meccha plugin off NAME              # keep it without using it
meccha plugin remove NAME
meccha plugin set NAME KEY VALUE    # a setting the plugin asks for
```

- **Meccha's own marketplace** is [`.claude-plugin/marketplace.json`](.claude-plugin/marketplace.json) in this repository. Most entries are somebody else's work, listed at the exact commit that was looked at; where one needs a big download, a strong machine or has a licence with limits, its description says so. The rest are Meccha's own, in [`plugins/`](plugins): speech, music, timing, 3D from a photo, ComfyUI, game engines, pixel art, surfaces and landscapes. The list and Meccha's own plugins ship inside the program; `meccha plugin update` fetches the newest.
- **Nothing a plugin brings runs while it is installed.** If it will start programs by itself later (tool servers, language servers, hooks), you see each command first and decide. An update that wants to start something new asks again.
- **Commands inside a skill** (`` !`command` ``) run when the skill is opened, never before, and under the same rules and questions as any other command. One that was refused or failed is named in the text.
- **Big plugins** take one line of the prompt each once the lists would grow long; the model opens one by its name to see its skills, commands and agents.
- **It is somebody else's code.** Once installed it works with your rights, in every folder. A project folder cannot install one or switch one on.
- **Names.** Where a plugin's skill, agent or command has the name of one you already have, yours stays and the plugin's is `plugin:name`. Its agents run on your model, whatever model they name.
- **Where it is kept:** `plugins/` in Meccha's configuration folder.

## Custom slash commands

A command is a Markdown file under `.meccha/commands/` (subdirectories become `:` in the command name):

```markdown
---
description: Explain a source file.
argument-hint: "[path]"
allowed-tools: Read, Grep, Glob
model: inherit
---
Explain $1 in detail. Focus on the main flow, edge cases, and risks.
Extra instructions: $ARGUMENTS
```

- `$ARGUMENTS` is replaced with the full argument string; `$1` … `$9` with whitespace-separated arguments.
- `allowed-tools` restricts built-in tools for that turn; `model` overrides the model for that turn; both are restored afterwards.
- Invoke in the REPL as `/hello world` or `/hello`.
- Built-in slash commands take precedence; unknown names check commands first, then skills.

## Project memory and self-evolution

Memory sources, in load order:

1. User: `~/.config/meccha/MECCHA.md`, `~/.config/meccha/rules/*.md`.
2. Project: for each ancestor directory from filesystem root to `cwd`, `MECCHA.md`, `AGENTS.md`, `.meccha/MECCHA.md`, `.meccha/rules/*.md`, and the index of Meccha's own notes on that folder (and of a `.meccha/memory/` it brings along).
3. Extra directories from `--add-dir`: their `MECCHA.md` and `AGENTS.md`.
4. Local: `<ancestor>/MECCHA.local.md`.
5. Durable lessons: `<cwd>/.meccha/lessons.jsonl`.
6. `SessionStart` hook `additionalContext`.

Memory is capped (60 KB per memory file, 160 KB total) to protect context. For long-running work, keep always-loaded memory short and use the topic memory store: compact knowledge notes, one file per topic, with `INDEX.md` as a small map of topic, summary, and tags. What Meccha notes about a folder by itself is kept under its config directory (`projects/<folder>/notes-…/`), not among your files; a `.meccha/memory/` you or your team put in a project is read where it is, and written to when git tracks it. Notes that earlier versions left in a project move over once. What you ask Meccha to remember is at hand in every later session in that folder. The index loads automatically; topic files stay on disk and the agent reads or greps only what it needs, so memory can grow across long sessions without filling the context window. Short-term continuity uses the conversation, compaction, and the persisted mission/task ledger. Per-agent memory lives beside it in `agent-memory/<agent>.md`.

`--bare` disables memory, skills, commands, agents discovery, settings, and discovery-based MCP config; built-in agents and built-in tools remain.

Durable lessons:

```bash
meccha evolve --lesson "Integration tests need a local model server on port 8731."
```

or in the REPL:

```text
/learn Integration tests need a local model server on port 8731.
```

Each JSONL line is `{"lesson":"…","created_at":"…"}`. Up to the newest 100 lessons are injected under `## Learned lessons` in future sessions in that project directory.

Skill evolution:

```bash
meccha evolve --from-session latest --name my-workflow --apply
```

or `/evolve my-workflow` in the REPL. Meccha sends a compact transcript to the model, asks for a reusable `SKILL.md` with YAML frontmatter, normalizes the skill name (lowercase, `[a-z0-9-]`, max 64 chars), and saves it to `.meccha/skills/<name>/SKILL.md`. Without `--apply`, the proposed skill is printed for review only. New skills load on the next session start (or in the next process).

## Sessions, compaction, and checkpoints

- Every agent session is appended as JSONL: a `meta` record, `message` records with timestamps, optional `title`, `summary`, and `snapshot` records.
- Session ids are UUIDs. `--session-id` lets automation choose one for new sessions or forks (letters, digits, `-` and `_`; a UUID keeps them unique).
- Titles default to the first user prompt (80 chars); `--name` overrides.
- `--resume`/`--continue` load message history and continue appending to the same session. `--fork-session` copies history to a new id with `parent_id` set in the transcript metadata and session listings.
- `--no-persist` keeps history in memory only. `/clear` ends the old transcript and creates a new session.
- `/compact` calls the model with a transcript summary prompt (bounded by context window), emits `PreCompact`/`PostCompact` hooks, and replaces older history with a `<conversation_summary>` user message (the user's requests verbatim, the files edited, and the model's summary) followed by the most recent messages kept verbatim, then saves a snapshot/summary. It refuses to compact when there are 2 or fewer messages.
- Auto-compaction runs before a model call when the estimated request (system prompt, history, and tool schemas) exceeds 80% of `context_window`. If the summary request fails, it falls back to dropping older messages without a model summary; long tool outputs are trimmed as a last resort. Subagents compact the same way.
- Checkpoints: `Write`, `Edit`, `MultiEdit`, and `NotebookEdit` back up the previous file (or record a newly created file) under the session `.files/` directory. `/undo` restores the most recent checkpoint; `/rewind N` rolls back the newest `N` file checkpoints in reverse order; `/checkpoints` lists them. A file that did not exist before is removed. Files that changed after Meccha's edit (by you or another program) are left alone and named.

## Reliability and provider behavior

- Streaming SSE parsing handles UTF-8 boundaries, arbitrary chunk splits, SSE comments/multiple data lines, and CRLF. If a provider stream yields no usable events, Meccha falls back to a non-stream completion request.
- Retries use exponential backoff with jitter (capped at 60 s) for transient network errors, streams cut off mid-reply, and HTTP 408/409/425/429/5xx, with `Retry-After` support, unlimited by default in sessions and missions and for 10 minutes with `-p` (`max_retries` / `MECCHA_MAX_RETRIES` or, with `-p`, `--max-retry-time` cap them). Looping or malformed output is resampled twice. Request errors include status and response body excerpt. Headless runs report each retry on stderr (text and json) or as `{"type":"system","subtype":"api_retry",...}` (stream-json).
- Tool calls are assembled from streaming deltas across Anthropic (`input_json_delta`) and OpenAI (`tool_calls` deltas with index-based argument accumulation).
- Tool arguments that are invalid JSON or fail schema expectations become tool errors the model can recover from; they do not crash the CLI.
- Streaming errors and max-turn exhaustion return structured error results with non-zero exit code in headless mode.
- For OpenAI, tool results become `role: "tool"` messages; for Anthropic they become `tool_result` blocks in user messages. Provider protocols are converted without leaking provider-specific fields into the agent loop.

## Known limits

- Voice stops after a minute without speech. Words spoken into the middle of a sentence keep the capital letter the recognizer gives them. Letting go of a held `Ctrl+T` is noticed at once in terminals that report key releases (the kitty keyboard protocol) and half a second later in others, tmux included; a system with key repeat turned off can only tap it.
- Provider pricing is optional (`provider.pricing` in `config.json`). Without it `/cost` and `total_cost_usd` stay `$0.00` and `--max-budget-usd` refuses to run rather than inventing prices. Pricing is per-million input/output/cache-read/cache-creation tokens.
- Legacy GET-only MCP SSE servers are not supported; use stdio or Streamable HTTP.
- `type: "command"` and `type: "http"` hooks execute. `prompt`, `agent`, `mcp_tool`, and async hooks are not executed; unsupported action types produce warnings. Hook events not listed above (such as `PermissionRequest`, `FileChanged`, `ConfigChange`, `PreModelSwitch`) are not emitted.
- `AskUserQuestion` is unavailable in non-interactive mode and returns a guidance error; the model should assume and continue.
- `/undo` and `/rewind` cover file changes made since 0.10.1; a session from an older version has no copies to restore. What a shell command deleted or changed comes back too; what cannot (for example a file of over 64 MB written over in place) is named with the reason.
- Memory and context estimates use a character-based heuristic, not a provider-specific tokenizer.
- Skills loaded through the `Skill` tool return instructions; their `allowed-tools`/`model` overrides apply to direct `/skill-name` invocation, not to model-initiated `Skill` calls.
- MCP HTTP supports Streamable HTTP request/response (JSON and SSE); it does not open a long-lived GET stream.
- How many tools load up front depends on the context window: `meccha doctor --model` shows the chosen tier. The rest are listed in `ToolSearch` and load in one step.
- A plugin installed in a running session gives its skills at once; its tool servers, hooks, commands, agents and language servers are there from the next start. Plugins that come as an npm package or an archive are not fetched yet, and output styles, workflows, themes, channels and monitors of a plugin are not used, nor hooks that are a prompt or an agent, or for events Meccha does not have. What is left out is named when you install. A skill's `allowed-tools` does not spare you a question here, and `context: fork`, `paths` and hooks written into a skill are not followed.
- Fallback model switching happens once per turn after the primary model's retries fail. SDK-style programmatic custom tool callbacks are not exposed.
- On Windows there is no sandbox yet: `sandbox` mode is not offered, and commands ask as in the other modes. The macOS builds have had no hands-on testing: CI starts the Intel one, and cross-compiles the Apple Silicon one without starting it.
- Subagent transcripts are appended to `transcript.jsonl` under the session directory as they run, so a crashed subagent can be resumed; its in-memory activity trace (the live view) keeps only the recent part.

## Testing and changes

See [docs/TESTING.md](docs/TESTING.md) for how to run the tests, [docs/DESIGN.md](docs/DESIGN.md) for the interface and behaviour contract, and [CHANGELOG.md](CHANGELOG.md) for what changed in each version.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for the full text. Included third-party work is credited in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
