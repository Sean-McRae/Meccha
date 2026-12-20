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
  <img src="https://img.shields.io/badge/version-v0.2.0-a78bfa?style=for-the-badge" alt="Version 0.2.0" />
</p>

<h1 align="center">Meccha</h1>

<p align="center"><strong>Local-first. Provider-agnostic. Self-evolving.</strong><br/>
A terminal coding agent written entirely in Rust.</p>

Meccha is a local-first terminal coding agent written entirely in Rust. It is a single native binary with streaming tool use, isolated subagents, layered permissions, lifecycle hooks, Model Context Protocol support, project memory, reusable skills and commands, resumable sessions, headless JSON/stream-JSON, interactive terminal UX, compaction, checkpoints, automatic code review, and self-evolution.

Meccha is its own project. It contains no advertising, telemetry, tracking, accounts, or references to other agent products. It ships with no contributors file.

## Contents

- [See it in action](#see-it-in-action) · [Architecture](#architecture-at-a-glance) · [Highlights](#highlights)
- [Requirements](#requirements) · [Build and install](#build-and-install) · [Quick start](#quick-start) · [Configuration](#configuration)
- [Command-line reference](#command-line-reference) · [Interactive mode](#interactive-mode) · [Built-in tools](#built-in-tools) · [Permissions](#permissions)
- [Hooks](#hooks) · [MCP](#mcp) · [Subagents](#subagents) · [Skills](#skills) · [Custom slash commands](#custom-slash-commands)
- [Project memory and self-evolution](#project-memory-and-self-evolution) · [Sessions, compaction, and checkpoints](#sessions-compaction-and-checkpoints)
- [Reliability and provider behavior](#reliability-and-provider-behavior) · [Known limits](#known-limits) · [Verification](#verification) · [License](#license)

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

- **One native binary.** No runtime, no daemon, no package manager at run time. `cargo build --release` produces a self-contained executable.
- **Bring your own model.** Anthropic Messages and OpenAI Chat Completions protocols, with streaming, tool-call assembly, retries, and non-stream fallback. Keyless local servers work out of the box.
- **Real coding tools.** Read, edit, multi-edit, write, search, shell, web, notebooks, tasks, background processes, and undo checkpoints. There are 24 built-in tools, plus MCP tools.
- **Interactive terminal UX.** Rounded welcome banner with git branch, rule-bounded composer, selectable themes and custom background colors, grouped slash palette with live hints and Tab completion, `@` file completion, visible cascading thinking, colored diffs, boxed approval/question dialogs, live subagent COT trees, `/doctor`, `/diff`, and a `/subagents` inspector. Screenshots are in [Interactive mode](#interactive-mode).
- **Safe by default.** Permission modes, wildcard allow/deny rules, workspace boundaries, secret-file refusal, and catastrophic-command blocking.
- **Autonomous when you want it.** Isolated subagents, parallel agent batches, automatic multi-file review, a `/research` workflow with cited sources, compaction, and self-evolution into reusable skills and durable lessons.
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

Install on your `PATH`:

```bash
cargo install --path .
```

Add a short `mech` shortcut (optional):

```bash
ln -s ~/.cargo/bin/meccha ~/.cargo/bin/mech
```

Update the installed binary after source changes:

```bash
meccha update
```

`meccha update` rebuilds with `cargo build --release` from the source tree the binary was installed from, then replaces the installed binary. Use `--source <DIR>` or `MECCHA_SOURCE` to point at a different checkout.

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
meccha                              # interactive REPL in the current directory
meccha "Fix the failing tests"      # one-shot interactive-style run (non-TTY stdin required for approval)
meccha -p "Summarize this repo"     # print mode (non-interactive)
meccha -p --output-format json "…"
meccha --continue                   # resume the latest session in this directory
meccha --resume <session-id>
```

In headless mode, anything that needs approval is denied unless you pass `--allowed-tools`, a permission rule, `--permission-mode acceptEdits`, or `--permission-mode bypassPermissions`.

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
2. Environment: `MECCHA_CONFIG_DIR`, `MECCHA_PROTOCOL`, `MECCHA_MODEL`; protocol-specific variables such as `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`, `OPENAI_BASE_URL`, `OPENAI_API_KEY`, `OPENAI_MODEL`. If `ANTHROPIC_BASE_URL` is set, the protocol defaults to Anthropic; if only `OPENAI_BASE_URL` is set, it defaults to OpenAI unless `MECCHA_PROTOCOL` overrides it.
3. Persistent `config.json` (`meccha config set-provider`).
4. Command-line flags: `--provider`/`--protocol`, `--base-url`, `--api-key`, `--model`, `--small-model`, `--max-tokens`. These win and are reported as source `cli`.

Endpoint building accepts a host root, a `/v1` root, or a full endpoint:

- Anthropic: `BASE/v1/messages`
- OpenAI: `BASE/v1/chat/completions` (or `BASE/chat/completions` when `BASE` already ends in `/v1`)

Auth styles:

- `none` — send no auth header (keyless local servers).
- `bearer` — `Authorization: Bearer <key>`.
- `x-api-key` — `x-api-key: <key>` (default for Anthropic).
- When `auth` is unset, Anthropic uses `x-api-key` and OpenAI uses `bearer`.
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
  "theme": null,
  "background": null
}
```

`theme` stores a preset name (`midnight`, `graphite`, `forest`, `plum`, `ocean`) or `custom`; `background` stores a custom `rrggbb` canvas color. Change both interactively with `/theme`.

## Command-line reference

Shared options are global: they work before or after a subcommand.

### Run modes

| Option | Description |
| --- | --- |
| `[PROMPT]...` | Prompt text; trailing arguments are joined with spaces |
| `-p`, `--print` | Non-interactive mode |
| `--output-format text\|json\|stream-json` | Output format (default `text`) |
| `--input-format text\|stream-json` | Input format (default `text`) |
| `--include-partial-messages` | Emit `stream_event` deltas in `stream-json` output |
| `--verbose` | Show extra tool activity and hook diagnostics |
| `--no-color` | Disable ANSI colors in interactive mode |

Without a prompt and with a terminal on stdin, Meccha starts the interactive REPL. With `-p` and no prompt, it reads the prompt from stdin. With `--input-format stream-json`, it reads one JSON user message per line; consecutive messages share one session.

`stream-json` input accepts either form per line:

```json
{"type":"user","message":{"role":"user","content":[{"type":"text","text":"First request"}]}}
{"type":"user","message":{"role":"user","content":"Second request"}}
```

Text lines that are not valid JSON are treated as plain prompts. Unknown event types are ignored with a note on stderr.

`json` output produces one `result` object. `stream-json` emits NDJSON events: `system/init`, `user` (prompts and tool results), `assistant` (complete messages with tool calls), `stream_event` (deltas when requested), `system/status` notices, and `result`. The `result` object includes `subtype`, `is_error`, `result`, `session_id`, `num_turns`, `duration_ms`, `duration_api_ms`, `stop_reason`, `usage`, and `modelUsage`.

Exit codes: `0` success; `1` runtime error, provider failure, failed `doctor`, or `error_max_turns`; `2` command-line parsing error from the argument parser.

### Provider and context

| Option | Description |
| --- | --- |
| `--provider <anthropic\|openai>` (alias `--protocol`) | Protocol override |
| `--base-url <URL>` | Provider base URL |
| `--api-key <KEY>` | Literal key (prefer env/config) |
| `--model <ID>` | Model id |
| `--small-model <ID>` | Small/fast model for lightweight subagents |
| `--max-tokens <N>` | Max output tokens per model call |
| `--cwd <DIR>` | Agent working directory |
| `--add-dir <DIR>` | Extra workspace directory; repeatable. Also contributes its `.meccha` context |
| `--system-prompt <TEXT>` | Replace the behavioral system prompt |
| `--append-system-prompt <TEXT>` | Append to the system prompt |
| `--bare` | Skip settings, memory, skills, commands, plugins, user/project MCP discovery |
| `--settings <PATH\|JSON>` | Extra settings file or inline JSON, applied last |
| `--setting-sources <user,project,local\|none>` | Select which setting/memory layers load |
| `--plugin-dir <DIR>` | Load `skills/`, `commands/`, `agents/` from a plugin directory; repeatable |
| `--agents <JSON\|PATH>` | Additional agent definitions |
| `--mcp-config <PATH\|JSON>` | Additional MCP server config; repeatable |
| `--max-turns <N>` | Maximum model turns per prompt (default 40) |
| `--agent <NAME>` | Use a named agent definition for the main session |
| `--auto-verify` / `--no-auto-verify` | Enable/disable automatic multi-file review (default on) |

Auxiliary paths such as `--add-dir`, `--plugin-dir`, and `--mcp-config` resolve relative to the directory you invoked Meccha from; `--cwd` only changes the agent workspace.

### Permissions and sessions

| Option | Description |
| --- | --- |
| `--permission-mode <default\|acceptEdits\|plan\|bypassPermissions\|dontAsk>` | Permission mode (aliases like `accept-edits`, `dont_ask` are accepted) |
| `--dangerously-skip-permissions` | Shortcut for `bypassPermissions` |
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
meccha config show [--json]
meccha config path
meccha config set-provider [--protocol …] [--base-url …] [--model …] [--small-model …]
                            [--api-key …] [--api-key-env …] [--auth none|bearer|x-api-key]
                            [--max-tokens N] [--context-window N]
meccha mcp list [--json]
meccha skills [--json]
meccha agents [--json]
meccha init
meccha evolve --lesson "…"
meccha evolve [--from-session ID|latest] [--name NAME] [--apply]
meccha update [--source DIR]
meccha version
```

- `sessions show` and `sessions export` default to the latest non-empty session in the current directory. Export writes Markdown; the default filename is `meccha-session-<first-8-chars>.md`.
- `evolve --lesson` appends a lesson to `<cwd>/.meccha/lessons.jsonl`. Lessons are injected into project memory in future sessions.
- `evolve` without `--lesson` asks the model to distill the chosen session into a `SKILL.md`. Without `--apply` it only previews the proposed skill.
- `init` writes a starter `MECCHA.md` if none exists. Run `/init` in a session for a model-written guide.
- `update` rebuilds the release binary from the local Meccha source tree and replaces the running installed binary. It needs the Rust toolchain and a local checkout; set `MECCHA_SOURCE` or pass `--source DIR` if the build path moved.

## Interactive mode

The REPL opens with a teal rounded banner and a rule-bounded input composer. Type `/` for live command hints, press `Tab` for completion (press `Tab` twice for the full list), press `?` then Enter or run `/help` for the grouped command palette, mention files with `@` (Tab completes paths), run `!cmd` for direct shell, and start a line with `#` to remember a durable lesson.

- **Welcome banner** — rounded teal frame with mascot, model, provider endpoint, working directory and git branch, permission mode, theme, session id, and tips.
- **Composer** — rule-bounded `❯` prompt; its accent color reflects the active permission mode. Hints are dimmed and clipped to the terminal width.
- **Themes and custom background** — `/theme` shows presets with color swatches (`default`, `midnight`, `graphite`, `forest`, `plum`, `ocean`); `/theme <name>`, `/theme bg #102a3a`, `/theme off`, and `/background #102a3a` switch appearance and save it in `config.json`. Canvas backgrounds paint every output line and clear the viewport when changed.
- **Status and diagnostics** — `/status` and `/context` show a colored context-usage bar; `/doctor` checks the provider, model list, context, loaded counts, and warnings; `/diff [path]` renders the working-tree diff with colored added/removed lines.
- **Slash palette and completion** — grouped `/help` palette, live hints while typing `/…`, styled completion candidates, and “Did you mean …?” suggestions for near-miss commands.
- **Cascading thinking** — visible as a tree with a bordered rail, nested `◆` branches, and a `Thought for Xs · N lines` footer.
- **Tool activity** — `⏺` tool rows with `⎿` results, colored diff hunks for edits, bash output, and todo checklists.
- **Live subagents** — each subagent gets a `╭─ ◆` tree with its own COT rail, tool activity, and completion summary. The strip above the composer summarizes todos and subagents. Use `/subagents` to pick one by number or id and inspect its cascading thinking, activity, and report.
- **Dialogs** — permission approvals and `AskUserQuestion` choices use boxed lavender dialogs with numbered options.
- **Turn footer** — turns, duration, token usage, and short session id after each turn.

<p align="center">
  <img src="docs/screenshots/welcome.png" alt="Meccha welcome banner and composer" width="92%" />
</p>
<p align="center"><sub>The welcome banner and rule-bounded composer. The accent and mode label follow the active permission mode.</sub></p>

<p align="center">
  <img src="docs/screenshots/slash-palette.png" alt="Meccha grouped command palette" width="92%" />
</p>
<p align="center"><sub><code>/help</code> opens the grouped command palette; <code>/</code> gives live hints, <code>Tab</code> completes, and <code>?</code> opens the same palette.</sub></p>

<p align="center">
  <img src="docs/screenshots/theme-palette.png" alt="Meccha theme palette with background swatches" width="92%" />
</p>
<p align="center"><sub><code>/theme</code> lists presets with background swatches; <code>/theme midnight</code> or <code>/theme bg #102a3a</code> applies a canvas and saves it.</sub></p>

| | |
| --- | --- |
| ![Midnight theme canvas](docs/screenshots/theme-midnight.png) | ![Custom background color](docs/screenshots/theme-custom.png) |
| Midnight theme with full-width canvas background | Custom background color saved across sessions |
| ![Inline doctor](docs/screenshots/doctor.png) | ![Colored git diff](docs/screenshots/git-diff.png) |
| `/doctor` checks provider, models, context bar, and loaded counts | `/diff` renders the working-tree diff with colored lines |
| --- | --- |
| ![Colored edit diff with cascading thinking](docs/screenshots/edit-diff.png) | ![Permission approval dialog with wrapped long command](docs/screenshots/permission-dialog.png) |
| Edit diff, inline code styling, and cascading thinking | Boxed approval with the full command wrapped inside the border |
| ![WebSearch results](docs/screenshots/websearch-result.png) | ![WebFetch summary](docs/screenshots/webfetch-result.png) |
| Clean numbered WebSearch results with title, URL, and snippet | Compact WebFetch header, page title, and readable excerpt |
| ![Parallel subagents live](docs/screenshots/subagents-live.png) | ![Subagent inspector](docs/screenshots/subagent-inspector.png) |
| Parallel Explore subagents with live tagged COT rails | `/subagents` inspector: thinking, activity, and final report |
| ![Question dialog](docs/screenshots/question-dialog.png) | ![Completed subagent tree](docs/screenshots/subagent-complete.png) |
| `AskUserQuestion` with numbered options | Subagent completion summary and status strip |

- `Ctrl+C` interrupts the current model turn and returns to the prompt; the session is kept.
- `Ctrl+D` exits. `SessionEnd` hooks run on exit.
- `!<command>` runs a shell command directly and prints its output.
- `# <lesson>` saves a durable lesson to `.meccha/lessons.jsonl`, applies it to the current system prompt, and reloads it in future sessions.
- Unknown `/name` first checks custom commands in `.meccha/commands/`, then skills in `.meccha/skills/`.
- Thinking is visible by default; subagent traces are captured per session and stay available through `/subagents` after completion.

### Built-in slash commands

| Command | Purpose |
| --- | --- |
| `/help` | Show the grouped command palette (same as `?` + Enter) |
| `/status` | Session id, model, provider, permission mode, context bar, token usage, working directory, theme, auto-review state |
| `/theme [NAME\|bg #HEX\|off]` | List appearance presets or switch theme / custom background (aliases `/background`, `/appearance`) |
| `/model [ID]` | List models from the provider, or switch model |
| `/provider` | Show resolved provider settings (secrets hidden) |
| `/permissions [MODE]` | Show or change permission mode |
| `/plan [TASK]` | Enter plan mode, or ask for a plan with plan mode on |
| `/doctor` | Check provider endpoint, model list reachability, context bar, loaded counts, and warnings |
| `/review [FOCUS]` | Review uncommitted changes with an isolated reviewer |
| `/diff [PATH]` | Show the working-tree diff vs HEAD with colored added/removed lines |
| `/ux [FOCUS]` | Audit interface UX with an isolated `ux-reviewer` subagent |
| `/research <QUESTION>` | Investigate a question with web search and fetch, then report with citations |
| `/init` | Create/update `MECCHA.md` from the repository |
| `/compact` | Summarize history into a handoff summary and persist a snapshot |
| `/context` | Context usage bar, system prompt estimate, and loaded counts |
| `/cost` | Session token usage; reports `$0.00` unless provider pricing is configured (Meccha does not invent cost estimates) |
| `/memory` | List loaded memory files |
| `/skills` | List skills |
| `/agents` | List agents |
| `/subagents [ID]` | List spawned subagents, then inspect one by number or id (cascading thinking, activity, final report) |
| `/mcp` | MCP server status |
| `/hooks` | Configured hook events |
| `/todos` | Current todo list |
| `/tasks` | Background processes and managed tasks |
| `/undo` | Restore the file from the last edit/write checkpoint |
| `/sessions` | Recent sessions in this directory |
| `/resume [ID]` | Resume a session by id (or latest) |
| `/export [PATH]` | Export this session as Markdown (default inside the working directory) |
| `/clear` / `/new` | End the current session and start a fresh one; `SessionEnd` then `SessionStart` hooks run |
| `/learn <LESSON>` | Append a durable lesson now and in future sessions |
| `/evolve [NAME]` | Turn this session into `.meccha/skills/<name>/SKILL.md` |
| `/exit` | Quit |

`/plan`, `/clear`, `/compact`, `/learn`, and `/evolve` are available only in the REPL.

## Built-in tools

Meccha exposes 24 built-in tools. MCP tools are exposed alongside them as `mcp__<server>__<tool>`.

| Tool | Behavior |
| --- | --- |
| `Read` | Read text files with line numbers; supports `offset`/`limit`; refuses binary files and secret `.env` files |
| `Write` | Create/overwrite files; stores a checkpoint; parent directories are created |
| `Edit` | Exact string replacement with uniqueness checks and a diff; requires a prior `Read` of that file |
| `MultiEdit` | Apply ordered exact edits to one file in one call; atomic on failure, one checkpoint, unified diff |
| `NotebookEdit` | Edit Jupyter notebook cells (replace/insert/delete) |
| `Glob` | Find files by glob pattern, respecting ignore files |
| `Grep` | Search file contents with regex, glob, path, and context options |
| `Bash` | Run shell commands with timeout (default 120s, max 600s), output truncation with saved overflow, and `run_in_background` |
| `BashOutput` | Read status and output tail of a background Bash task |
| `WebFetch` | Fetch an HTTP(S) URL and convert HTML to readable text |
| `WebSearch` | Search the web via DuckDuckGo HTML/lite, with Bing RSS and arXiv fallbacks for resilient results |
| `Agent` | Run an isolated subagent and receive only its final report |
| `Skill` | Load a skill's full instructions by name |
| `TodoWrite` | Replace the session todo list |
| `TaskCreate`, `TaskGet`, `TaskList`, `TaskUpdate`, `TaskStop` | Managed task list plus background process stop |
| `AskUserQuestion` | Ask one to four multiple-choice questions in interactive mode; unavailable headless |
| `EnterPlanMode`, `ExitPlanMode` | Enter plan mode or request approval to leave it |
| `ListMcpResourcesTool`, `ReadMcpResourceTool` | List/read resources across connected MCP servers |

Safety behavior:

- `.env` files and binary files are refused by `Read`.
- `Edit` and `MultiEdit` require the file to have been read in the session. `MultiEdit` writes nothing if any edit fails.
- Large tool outputs are saved under the session `.files/` directory instead of flooding context.
- `Bash` sets `MECCHA=1` and `MECCHA_SESSION_ID` for child processes.
- Catastrophic shell patterns (recursive deletes of root/home, raw block-device writes, fork bombs, piping downloads into a shell) are blocked even under `bypassPermissions`.
- Explicit deny rules and hook denials still apply under `bypassPermissions`.

## Permissions

Modes:

| Mode | Read-only tools | Edits | Mutating Bash / other asks |
| --- | --- | --- | --- |
| `default` | Auto-allow | Ask | Ask |
| `acceptEdits` | Auto-allow | Auto-allow inside workspace (`--cwd`, `--add-dir`, `permissions.additionalDirectories`); ask outside | Ask |
| `plan` | Auto-allow | Deny | Deny; read-only Bash and read-only subagents (`Explore`, `Plan`, `file-picker`, `code-reviewer`, `ux-reviewer`, `researcher`) are allowed |
| `bypassPermissions` | Allow | Allow | Allow (except deny rules, hook denials, catastrophic commands) |
| `dontAsk` | Auto-allow | Deny | Deny |

Interactive approval prompt (boxed; type `1`/`y`, `2`/`a`, or `3`/`n`):

```text
╭─ Permission required ─────────────────────────────────────────╮
│   tool Bash                                                   │
│     $ curl -sL "https://example.com/very/long/query?..."      │
│       ?search_query=all:%22context+rot%22&max_results=1       │
│   Bash requires approval                                      │
│                                                               │
│   Do you want to proceed?                                     │
│   ❯ 1. Yes                                                    │
│     2. Yes, and don't ask again this session                  │
│     3. No (default)                                           │
╰───────────────────────────────────────────────────────────────╯
  Choose [1-3, y/a/n] (default: 3) ›
```

Long commands and URLs wrap inside the dialog instead of truncating or crossing the border, so the full command is visible before approval. The inline tool row still shows a compact label.

Choosing `a` or `2` remembers that exact tool/target for the session. In headless mode, an approval request is denied with a message explaining which flags or rules would allow it. `ExitPlanMode` is an approval prompt in `plan` mode; approving it returns to `default` mode.

Rule syntax (`allow`, `deny`, `ask`, `--allowed-tools`, `--disallowed-tools`):

- `Tool` matches all uses of that tool.
- `Tool(specifier)` matches with `*` wildcards and `?`; examples:
  - `"Bash(git status)"`, `"Bash(git *)"`, legacy `"Bash(cargo test:*)"` (equivalent to `cargo test *`)
  - `"Read(src/**)"`, `"Write(src/*)"` (matched against raw, resolved, and cwd-relative paths)
  - `"WebFetch(domain:example.com)"` or `"WebFetch(https://example.com/*)"`
  - `"Agent(Explore)"`, `"Skill(my-skill)"`, `"mcp__server__tool"`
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

## Hooks

Hooks are shell commands configured under `hooks` in settings. Each hook receives one JSON object on stdin containing `session_id`, `cwd`, `hook_event_name`, `permission_mode`, and event-specific fields. Hooks run in the working directory. A non-zero exit is a warning unless it is `2` (blocking). A timeout is a warning. Bad hooks never panic the agent.

Supported events:

| Event | When | Matcher target | Extra payload |
| --- | --- | --- | --- |
| `SessionStart` | Startup, resume, or `/clear` | source (`startup`, `resume`, `clear`) | `source` |
| `UserPromptSubmit` | Before a user prompt enters the turn | — | `prompt` |
| `PreToolUse` | Before permission checks | tool name | `tool_name`, `tool_input`, `tool_use_id` |
| `PostToolUse` | After a successful tool call | tool name | tool fields plus `tool_response` |
| `PostToolUseFailure` | After a failed tool call | tool name | tool fields plus `error` and `tool_response` |
| `Notification` | When an interactive permission prompt is about to appear | tool name | `message`, `title`, `notification_type: permission_required` |
| `SubagentStart` | Before a subagent runs | agent name | subagent prompt fields |
| `SubagentStop` | After a subagent ends | agent name | result/error fields |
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

Only `type: "command"` hooks are supported; other action types produce a warning. Matchers accept a regex (tested with `Regex`) or a wildcard pattern.

Settings `env` is applied to the process before hooks, MCP stdio children, and Bash run, so hook scripts and commands inherit it.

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

## Subagents

Subagents run with their own context and return only a final report. They cannot recurse past depth 3. When a batch has multiple tool calls and at least one is `Agent`, the ready calls run concurrently.

Built-in agents:

| Name | Default tools | Model | Purpose |
| --- | --- | --- | --- |
| `general-purpose` | All | Main | Multi-step coding/research with a clean context |
| `Explore` | Read, Glob, Grep, WebFetch, WebSearch | Small | Fast read-only codebase exploration |
| `Plan` | Read, Glob, Grep, WebFetch, WebSearch | Small | Architecture and implementation planning |
| `code-reviewer` | Read, Glob, Grep, Bash | Main | Severity-ranked review of diffs/edited files |
| `researcher` | Read, Glob, Grep, WebFetch, WebSearch | Main | Read-only web research: cited brief, cross-checked claims, open questions |
| `ux-reviewer` | Read, Glob, Grep, WebFetch, WebSearch | Main | Interface review: hierarchy, contrast, copy, accessibility, interaction polish |
| `test-runner` | Read, Glob, Grep, Bash | Main | Runs tests/build checks and reports diagnostics |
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
---
You are a documentation auditor. Compare README claims with the actual
command-line flags and report concrete discrepancies with file paths.
```

- `model`: `small`, `fast`, `inherit`, `default`, or an explicit model id.
- `permissionMode` or `permission-mode`: optional mode for subagent runs.
- Custom agents replace built-ins with the same name.
- `--agents` accepts a JSON object keyed by agent name with `description`, `prompt`, `tools`, `disallowedTools`, `model`, and `permissionMode`.
- `--agent <NAME>` uses a definition for the **main** session: its `tools` restrict available built-in tools, its `disallowedTools` are denied, its body is prepended to the system prompt, and its `permissionMode` applies unless a CLI mode was set.

Automatic review (`--auto-verify`, on by default): after a turn edits two or more distinct files, the main agent launches an isolated `code-reviewer` subagent with the edited file list, emits an `Auto-review: N files changed; running an isolated code-reviewer subagent…` notice, and injects the severity-ranked report into the turn as feedback.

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
2. Project: for each ancestor directory from filesystem root to `cwd`, `MECCHA.md`, `AGENTS.md`, `.meccha/MECCHA.md`, `.meccha/rules/*.md`.
3. Extra directories from `--add-dir`: their `MECCHA.md` and `AGENTS.md`.
4. Local: `<ancestor>/MECCHA.local.md`.
5. Durable lessons: `<cwd>/.meccha/lessons.jsonl`.
6. `SessionStart` hook `additionalContext`.

Memory is capped (60 KB per memory file, 160 KB total) to protect context. `--bare` disables memory, skills, commands, agents discovery, settings, and discovery-based MCP config; built-in agents and built-in tools remain.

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
- Session ids are UUIDs. `--session-id` lets automation choose one for new sessions or forks; it must be a valid UUID.
- Titles default to the first user prompt (80 chars); `--name` overrides.
- `--resume`/`--continue` load message history and continue appending to the same session. `--fork-session` copies history to a new id with `parent_id` set in the transcript metadata and session listings.
- `--no-persist` keeps history in memory only. `/clear` ends the old transcript and creates a new session.
- `/compact` calls the model with a transcript summary prompt (bounded by context window), emits `PreCompact`/`PostCompact` hooks, replaces older history with a `<conversation_summary>` user message plus an assistant acknowledgement, saves a snapshot/summary, and persists the new state. It refuses to compact when there are 2 or fewer messages.
- Auto-compaction runs before a model call when the estimated token count exceeds 80% of `context_window` and there are more than 4 messages; failures are surfaced as a notice rather than killing the turn when non-strict.
- Checkpoints: `Write`, `Edit`, and `NotebookEdit` back up the previous file (or record a newly created file) under the session `.files/` directory. `/undo` restores the most recent checkpoint and removes a file that did not exist before.

## Reliability and provider behavior

- Streaming SSE parsing handles UTF-8 boundaries, arbitrary chunk splits, SSE comments/multiple data lines, and CRLF. If a provider stream yields no usable events, Meccha falls back to a non-stream completion request.
- Retries use exponential backoff for transient network errors, HTTP 408/409/425/429/5xx, with `Retry-After` support and bounded attempts. Request errors include status and response body excerpt.
- Tool calls are assembled from streaming deltas across Anthropic (`input_json_delta`) and OpenAI (`tool_calls` deltas with index-based argument accumulation).
- Tool arguments that are invalid JSON or fail schema expectations become tool errors the model can recover from; they do not crash the CLI.
- Streaming errors and max-turn exhaustion return structured error results with non-zero exit code in headless mode.
- For OpenAI, tool results become `role: "tool"` messages; for Anthropic they become `tool_result` blocks in user messages. Provider protocols are converted without leaking provider-specific fields into the agent loop.

## Known limits

- Provider pricing is not configured; `/cost` and `total_cost_usd` use `$0.00` rather than estimated prices.
- Legacy GET-only MCP SSE servers are not supported; use stdio or Streamable HTTP.
- Only `type: "command"` hooks execute; prompt/HTTP hook action types are parsed but reported as unsupported warnings.
- `AskUserQuestion` is unavailable in non-interactive mode and returns a guidance error; the model should assume and continue.
- Checkpoints support single-step `/undo` (most recent edit/write), not multi-step rewind UI.
- Memory and context estimates use a character-based heuristic, not a provider-specific tokenizer.
- Skills loaded through the `Skill` tool return instructions; their `allowed-tools`/`model` overrides apply to direct `/skill-name` invocation, not to model-initiated `Skill` calls.
- MCP HTTP supports Streamable HTTP request/response (JSON and SSE); it does not open a long-lived GET stream.

## Verification

See [docs/VERIFICATION.md](docs/VERIFICATION.md) for the exact end-to-end checks run against a local Arcane server, including headless formats, tools, permissions, hooks, MCP transports, sessions, subagents, auto-review, compaction, interactive tmux flows, screenshot-based visual review (images in [`docs/screenshots/`](docs/screenshots/)), and self-evolution.

## License

Licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) for the full text.
