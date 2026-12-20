# Meccha end-to-end verification

Date: 2026-12-20
Crate: `meccha 0.2.0` (Rust, Linux x86_64, Rust toolchain 1.100.1)
Model server: Arcane `0.42.11` at `http://192.168.68.76:8731`, model `crucible`, keyless auth
Provider config written to `~/.config/meccha/config.json`:

```json
{
  "protocol": "anthropic",
  "base_url": "http://192.168.68.76:8731",
  "model": "crucible",
  "small_model": "crucible",
  "auth": "none",
  "max_tokens": 32000,
  "context_window": 524288
}
```

All fixtures and raw logs were written under `target/e2e/` (gitignored) during verification. The project was later moved to `/home/wsl/meccha/meccha`, the old `target/` directory was removed, and the project was rebuilt and retested from the new path. The commands below were run from the crate root with `./target/debug/meccha`.

## Unit and compile checks

- `cargo check` — clean, no warnings.
- `cargo test` — 32 unit tests passed, 0 failed:
  - config aliases and endpoint building
  - context frontmatter, project memory/skills/commands/agents loading
  - Anthropic/OpenAI request conversion, SSE framing, non-stream parsing
  - permissions: modes, rules, bypass limits, workspace checks
  - hooks: exit-code blocking, updated input, permission decisions, prompt context
  - sessions: round trip and fork
  - file tools: read-before-edit, edit uniqueness, notebook cells, glob/grep, `.env` blocking, undo, todo/tasks
  - shell: foreground execution, background start/stop
  - web: HTML stripping, search result parsing
  - MCP: stdio mock initialize/list/call
  - evolve: skill-name sanitizing, lesson persistence

## Live provider and headless modes

1. `meccha doctor --full` (Anthropic protocol)
   - Model list reachable: `crucible`; server version `0.42.11`.
   - Chat completion returned `MECCHA_OK`.
   - Tool-call check emitted `ping` with `{"value":7}`.
   - Exit code 0; context showed 6 built-in agents.

2. `meccha --provider openai doctor --full` (also tested with `--provider` after the subcommand)
   - Endpoint `http://192.168.68.76:8731/v1/chat/completions`.
   - Model list, chat completion, and tool call all passed; exit 0.

3. OpenAI protocol agent run
   - Prompt: create `openai_ok.txt` with `OPENAI_STREAM_OK`, read it back, reply `DONE`.
   - Result `success`, file contained `OPENAI_STREAM_OK`; streaming tool call worked over Chat Completions SSE.

4. Unreachable provider
   - `meccha --base-url http://127.0.0.1:9 doctor --full --json` returned exit 1, `ok:false`, `model_list_ok:false`, and a network error for `/v1/models`.

5. Headless output formats
   - Text: `meccha --cwd … -p --permission-mode bypassPermissions "Reply with exactly HELLO_MECCHA"` printed `HELLO_MECCHA`, exit 0.
   - JSON: `--output-format json` returned a single `result` object with `subtype:"success"`, `is_error:false`, `result:"JSON_MECCHA"`, `session_id`, `num_turns:1`, usage and modelUsage fields.
   - Stream JSON with partials: 21 NDJSON lines containing `system/init`, `user`, 17 `stream_event/content_block_delta` lines, one `assistant`, and one `result` with `result:"STREAM_MECCHA"`.
   - `--max-turns 1` on a task needing more turns returned exit 1, `subtype:"error_max_turns"`, `is_error:true`, `num_turns:1`, with a clear continuation message.

6. Stream-JSON input, multi-turn in one session
   - Three user messages piped via `--input-format stream-json`:
     1. Create `tools_test.txt` with lines `alpha`, `beta`, `gamma` using `Write`.
     2. Read it, change `beta` to `BETA` using `Edit`, reply with content.
     3. Run `printf 'BASH_OK\n'` with `Bash`, then `Glob` for `*.txt`.
   - Observed tool sequence: `Write`, `Read`, `Read`, `Edit`, `Read`, `Bash`, `Glob`.
   - Observed tool results: `Wrote 16 bytes…`, numbered file content, diff replacing `-beta`/`+BETA`, `stdout: BASH_OK`, exit 0, `tools_test.txt`.
   - Three `result` events, all `success`; final file content `alpha\nBETA\ngamma` (16 bytes).

7. Piped stdin and system prompt override
   - Prompt piped on stdin with `--bare --append-system-prompt "Your system prompt marker is SYS_MARKER_314."` returned `SYS_MARKER_314`.

## Permissions and workspace boundaries

1. Default headless mode: Write to `denied.txt` was not executed; result explained that approval is unavailable and suggested flags/rules/modes. File absent.
2. `--permission-mode acceptEdits`: Write created `allowed.txt` with `yes`.
3. `--permission-mode plan`: Write was denied (`plan mode does not allow file edits`); file absent.
4. `--allowed-tools Write` in default headless mode: created `allowed_by_flag.txt` with `good`.
5. `--add-dir target/e2e/extra --permission-mode acceptEdits`: Write to `target/e2e/extra/added_write.txt` was allowed and created with `ADDED_OK`.
6. Same Write attempt **without** `--add-dir`: denied (`write outside the working directory`), file absent.
7. Tool exposure checks from `system/init` events:
   - `--tools "Read,Glob"` reduced built-ins to `['Read', 'Glob']`.
   - `--disallowed-tools "Write,Edit,Bash"` removed those three (22 tools minus 3).
   - Full built-in list is 22 before `BashOutput` was added; 23 with `BashOutput`.

## Hooks

1. `SessionStart` hook returning `additionalContext: "The session marker is HOOK_SESSION_CONTEXT_XYZ."`:
   - Prompt asking for the session marker returned `HOOK_SESSION_CONTEXT_XYZ`.
2. `PreToolUse` hook on `Write` returning `permissionDecision:"deny"`:
   - Even with `--permission-mode bypassPermissions`, the Write was blocked with the hook reason and the file was not created.
3. `PreToolUse` hook on `Read` returning `additionalContext: "PRE_HOOK_CTX_555"`:
   - The Read tool result included `Hook context: PRE_HOOK_CTX_555`; the model reported the marker.
4. `SessionEnd` hook:
   - After a headless reply, the hook wrote `{"event":"SessionEnd","reason":"exit"}` and its `systemMessage` (`SESSION_END_SYSTEM_MSG`) appeared on stderr.
5. `Notification` hook in interactive tmux:
   - When the Write approval prompt appeared, the hook wrote `{"event":"Notification","type":"permission_required","title":"Permission required","message":"Meccha needs approval to use Write"}`.
   - Answering `n` denied the tool; a follow-up prompt completed normally.

## MCP

1. Stdio mock server (initialize, tools/list, tools/call):
   - `meccha --cwd … mcp list --json`: server `mock` status `connected`, 1 tool (`mcp__mock__echo`), no warnings.
   - `doctor --json`: `ok:true`, `mcp_ok:true`, server connected.
   - Agent prompt with `--allowed-tools mcp__mock__echo`: tool call `mcp__mock__echo` with `{"text":"MCP_WORKS"}`, tool result `echo:MCP_WORKS`; final answer reported it.
2. Inline `--mcp-config '{"mcpServers":{…}}'`: listed `inline` connected with `mcp__inline__echo`.
3. Streamable HTTP mock server with two endpoints:
   - `/mcp` returning `application/json`
   - `/sse` returning `text/event-stream` (`data:` framed response)
   - Required custom header `X-Test: ok`; server also issued `Mcp-Session-Id` and verified it was sent on later requests.
   - `mcp list --json`: both `httpjson` and `httpsse` connected, tools `mcp__httpjson__echo` and `mcp__httpsse__echo`, no warnings.
   - Request log confirmed initialize + notifications/initialized + tools/list, with `sess-json` / `sess-sse` propagated and `xtest:"ok"`.
   - Agent prompt: `mcp__httpjson__echo` returned `http-echo:HTTP_MCP_OK`.
   - `ListMcpResourcesTool` returned the `memo://hello` resource; `ReadMcpResourceTool` returned `RESOURCE_HELLO_HTTP`.

## Sessions, fork, export, persistence

Scratch directory `target/e2e/session`, fixed ids:

- Session `11111111-1111-4111-8111-111111111111`, name `First Test`: prompt to remember codeword `PERSIST_ALPHA` succeeded.
- `--resume <id>`: answered `PERSIST_ALPHA` from history, same session id.
- `--continue --fork-session --session-id 2222… --name "Fork Test"`: answered `PERSIST_ALPHA`; listing showed parent `1111…` and 16 messages in the fork.
- `sessions list --json`: after a bug fix, only the two non-empty sessions are shown; old empty sessions are hidden.
- Bug found and fixed during testing: inspection subcommands were creating empty sessions because session setup ran in `prepare` for every command. Session creation and `SessionStart` hooks now run only for agent sessions. A follow-up check showed doctor/evolve/list do not change session count.
- `--no-persist`: result returned, session count unchanged (7 before and after in the test directory with legacy empties present; count check included list subcommand).
- `sessions show` (latest) printed Markdown transcript of the fork (16 messages).
- `sessions export <id> -o …` wrote Markdown with session metadata and messages.
- `/clear` in interactive mode ended one session and created a new one; `/undo` restored a newly created file; `/export` wrote Markdown inside the working directory.

## Subagents and auto-review

1. Parallel subagents:
   - Prompt asked for two `Explore` subagents in parallel.
   - The assistant emitted one message with two `Agent` tool uses in the same batch.
   - Both completed and the main agent returned a combined report (no `.rs` files in the context fixture; plugin entries summarized).
2. Automatic review:
   - Prompt with auto-verify enabled asked to create `review_a.txt` (alpha) and `review_b.txt` (beta) with Write.
   - Assistant made both Write calls; stream-json emitted `system/status` notice `Auto-review: 2 files changed; running an isolated code-reviewer subagent…`.
   - Files were created; final result reported the review confirmed byte-exact contents and mentioned residual findings.
   - `--no-auto-verify` runs did not emit this notice.

## Compaction

- Isolated config via `MECCHA_CONFIG_DIR=target/e2e/compact-config` with `context_window: 8000`.
- Sent three stream-json user messages; first included ~36k estimated tokens of filler text.
- On the next turn, Meccha emitted `Context is near its limit (~36388 / 8000 tokens). Compacting automatically…`.
- All three turns returned `success`; conversation continued after compaction.
- Interactive `/compact` returned `Compacted conversation into a 760-character summary.` and continued the session normally.

## Self-evolution

1. `meccha evolve --lesson "test lesson"` recorded `.meccha/lessons.jsonl`; `doctor --json` listed the lessons file in memory. A later prompt asking for the learned lesson returned the lesson text from project memory.
2. `meccha --cwd target/e2e/evolve evolve --name e2e-learned --apply`:
   - Learned from a real three-file/session completion (create, read back, edit if needed).
   - Saved `.meccha/skills/e2e-learned/SKILL.md` with YAML frontmatter and a structured workflow.
   - `meccha skills --json` listed `e2e-learned` with the generated description.
3. Interactive `/learn INTERACTIVE_LESSON_XYZ` saved the lesson and `/evolve interactive-learned` generated and saved `.meccha/skills/interactive-learned/SKILL.md` during the tmux run.

## Interactive tmux verification

The REPL was driven through tmux at 170×55 with `--no-color` in the `target/e2e/context` fixture. All checks passed:

- Banner, model/protocol/working directory, and prompt rendered.
- `/help` listed commands.
- `/status` showed session id, `model crucible`, `permissions default`, `auto-review on`.
- `!echo SHELL_BANG_OK` printed `SHELL_BANG_OK`.
- Custom command `/hello world` returned `COMMAND_MARKER_99 arguments=world`.
- Custom skill `/test-skill alpha beta` returned `SKILL_MARKER_42` and `alpha beta`.
- `/permissions acceptEdits` and `/permissions default` updated mode.
- `/clear` created a new session.
- Prompt to create a file triggered `Allow Write(/abs/path/interactive_allowed.txt)? … Write requires approval`; answering `y` created the file with `yes`.
- `/undo` printed `Removed newly created file …` and the file was gone.
- `/learn`, `/compact`, `/model`, `/provider`, `/context`, `/cost`, `/memory`, `/skills`, `/agents`, `/mcp`, `/hooks`, `/todos`, `/tasks`, `/sessions`, `/export`, `/plan`, `/evolve`, and `/exit` all worked.
- `/exit` ended the tmux session.
- Extra checks:
  - A custom command with `allowed-tools: Read`, run in `bypassPermissions` mode, could not use Write (`cmd_blocked.txt` absent) and returned the restricted result; normal commands worked after the turn (overrides restored).
  - A skill with `user-invocable: false` was rejected for direct `/hidden-skill` invocation with a message to use the Skill tool.
  - `AskUserQuestion` displayed `Color — …` with options Red/Blue; selecting `1` returned `Color: Red` to the model, which replied `PICKED=Red`.
  - Permission approval was tested in the hook fixture as above.

## Interactive UX overhaul verification (screenshots)

Date: 2026-12-20. Build: `cargo check` clean, `cargo test` 32/32 passed, `cargo build --release` produced a 7.8 MB binary (`meccha 0.1.0`; the UX work shipped in `v0.2.0`). Live model: Arcane `crucible`.

Method: the binary ran in tmux sessions at 112 columns with `TERM=xterm-256color` and `COLORTERM=truecolor`. ANSI frames were captured with `tmux capture-pane -e -p`, converted to HTML (SGR truecolor/256, bold, dim, italic), and rendered to PNG with Playwright Chromium at 2x scale. Curated images are in `docs/screenshots/`.

Visual and interaction checks:

- **Welcome banner** (`welcome.png`): 100-column rounded teal box with mascot, `Meccha v0.1.0`, model `crucible`, provider `anthropic · 192.168.68.76:8731 · keyless`, directory, access `default · auto-review on`, session id, and Tips; the composer shows a `─ default ─` rule and a dim, width-clipped hint. A bug where piped `tput cols` reported 80 was found and fixed by reading the controlling terminal (`stty size`) with a short cache.
- **Slash palette and completion** (`slash-palette.png`): typing `/` shows the live hint `/help · /status · /model · /permissions · /subagents … Enter opens palette · Tab completes`; `/he` + Tab completed `/help`; `/perm` + Tab completed `/permissions` without inserting `[mode]`; the second Tab listed all 26 built-in commands with teal names and dim descriptions. `/help` + Enter, bare `/` + Enter, and `?` + Enter each opened the grouped palette (Session, Model & permissions, Context & memory, Code & review, Agents & tools, Learning), complete with banner at 112×66.
- **Unknown command**: `/subagentz` printed `✗ Unknown command '/subagentz'.` and `· Did you mean /subagents?`, followed by palette guidance.
- **@ file completion**: `@hel` showed the mention hint and Tab completed `@hello.txt`; the hint disappears once the path is exact.
- **Shell mode**: `!cat hello.txt` printed `stdout: hello world` and `Exit code: 0`.
- **Permission approval** (`permission-dialog.png`): Write and Edit requests opened a lavender `╭─ Permission required ─` box with the tool target, reason, and numbered `Yes / Yes, and don't ask again this session / No`; choosing `1` executed the tool, and `a` was accepted for Agent approval during testing.
- **Edit diff** (`edit-diff.png`): `Edit(hello.txt)` showed `Updated hello.txt.`, `@@ -1 +1 @@`, a red-background `- hello world` line, a green-background `+ hello meccha` line, and inline code/highlighting in the surrounding answer. Screenshot review found a streaming wrap bug that dropped the space and tail at the wrap point; this was fixed and long lines now wrap with continuation indentation.
- **Cascading thinking**: main and subagent thinking show `✻ Thinking`, a `│` rail, nested bullets, and `╰─ Thought for Xs · N lines`. Separate subagent reasoning blocks previously glued together; an explicit newline separator was added.
- **Question dialog** (`question-dialog.png`): `AskUserQuestion` opened a lavender `Color` box with three options and descriptions; choosing `3` returned `Color: Lavender` to the model.
- **Parallel subagents** (`subagents-live.png`): two Explore subagents spawned in one turn and ran concurrently with tagged rails `[Explore·<short>]`, live COT, tool rows/results, and completion summaries. In the two-agent run, they finished with 10 turns / 18 tools / 109.6s and 14 turns / 24 tools / 115.7s; `/todos` showed 4 completed items and the status strip showed `☒ 4 done · /todos · ◆ 2 subagents · /subagents`. Screenshot review found duplicate Agent result previews and tab-expanded overflow; duplicates were removed and tabs are flattened.
- **Subagent selection and inspection** (`subagent-inspector.png`, `subagent-complete.png`): `/subagents` listed both Explore runs with #, type, status, turns, tools, time, and description plus a selector prompt; selecting by number showed `◆ Explore`, status/model/stats/id/started, `Cascading thinking`, `Activity` with wrapped continuation lines, and `Final report` with markdown headings, bullets, bold, and inline code rendered. A follow-up single-Explore run (2 turns, 1 tool, 1.7s) verified the final inspector formatting, and `/subagents 2` and `/status` also worked.
- **Session status**: `/status` showed session id, model, provider, permissions, context estimate, token usage, working directory, subagent count, and auto-review state.
- `/exit` ended the session cleanly.

Screenshot index: `welcome.png`, `slash-palette.png`, `edit-diff.png`, `permission-dialog.png`, `question-dialog.png`, `subagents-live.png`, `subagent-complete.png`, `subagent-inspector.png` under `docs/screenshots/`.

## Release v0.2.0 verification

Date: 2026-12-20. Added the `meccha update` subcommand (rebuilds with `cargo build --release` from the local source tree and atomically replaces the installed binary) and documented the `mech` shortcut. Verified `cargo test` 32/32 passed, `cargo build --release` produced `meccha 0.2.0`, `meccha update` run from `/tmp` rebuilt and replaced `/home/wsl/.cargo/bin/meccha`, and both `meccha version` and `mech version` reported `meccha 0.2.0 (linux/x86_64)`.

## UX polish round 2 verification (unreleased on top of v0.2.0)

Date: 2026-12-20. Build: `cargo test` 33/33 passed, `cargo build --release` succeeded, and the installed binary was updated. Theme and canvas colors are truecolor at 112 columns.

Added:

- Themes and custom background: `/theme` preset palette with swatches, `/theme <name>` (`midnight`, `graphite`, `forest`, `plum`, `ocean`, `default`), `/theme bg #rrggbb`, `/theme off`, and `/background` alias. Theme and background persist in `config.json`; canvas backgrounds paint every output line, clear the viewport when changed, and are re-applied after ANSI resets and inside the composer prompt.
- REPL polish: welcome banner shows git branch and theme; `/status` and `/context` show a colored context bar; new `/doctor`, `/diff [path]`, and `/ux [focus]` commands; `# <lesson>` remembers a durable lesson from the prompt; grouped palette now has 30 built-in commands.
- Tools and autonomy: new `MultiEdit` built-in tool (ordered edits to one file, atomic on failure, single checkpoint and `/undo`, unified diff) and new built-in `ux-reviewer` read-only subagent (7 built-in agents total). Plan mode allows `ux-reviewer`.

Checks:

- `cargo test`: 33 passed, 0 failed. The new MultiEdit test verifies an atomic failure leaves the file unchanged, a two-edit success reports both changes in the diff, and one `/undo` checkpoint restores the original file.
- tmux at 112 columns (`TERM=xterm-256color`, `COLORTERM=truecolor`) with a copied config: `/theme` listed presets and swatches; `/theme midnight` applied and saved `midnight · #0b1220`; `/theme bg #102a3a` applied and saved `custom · #102a3a`; a fresh session with the same config restored the custom background and banner theme; `/theme off` restored default; `/status` showed the context bar and theme row; `/doctor` reported the model list reachable (1 model), context bar, loaded counts (1 memory, 0 skills, 0 commands, 7 agents), and session details; `/diff src/config.rs` showed the colored working-tree diff; `# Always verify UI changes with tmux captures` saved to `.meccha/lessons.jsonl`; `/help` showed all 30 commands; project launch showed `directory ~/meccha/meccha · git main`.
- `meccha agents` listed 7 built-in agents including `ux-reviewer`.
- Screenshots recaptured/added under `docs/screenshots/`: `welcome.png`, `slash-palette.png`, `theme-palette.png`, `theme-midnight.png`, `theme-custom.png`, `doctor.png`, `git-diff.png`. The screenshot converter was updated to preserve SGR state across lines so full-width canvas backgrounds render correctly.
- Live `/ux` run: `/ux focus only on src/theme.rs canvas painting and prompt readability` spawned a tagged `ux-reviewer` subagent with live COC rail, tool activity, and code inspection. The review found a real seam: highlighted slash input lost the canvas background after SGR resets in the composer highlighter. The highlighter now re-applies the canvas background through `paint_prompt_canvas`, and a custom-background session typing `/theme` was recaptured to verify the live hint and highlighted command keep the background.
- Limits: `/ux` was interrupted before finishing its full report, so no final `ux-reviewer` findings were applied beyond the composer-background fix. Canvas background relies on padded full-width lines and erase-to-end-of-line support; 256-color and non-112-column layouts were not screenshot-reviewed.

## UX polish round 3 verification (web/research output and dialogs, unreleased on top of v0.2.0)

Date: 2026-12-20. Build: `cargo test` 39/39 passed, `cargo build --release` succeeded, and the installed binary was updated (`meccha 0.2.0`).

Fixed and added:

- Dialog wrapping: `theme::wrap_plain` now preserves explicit line breaks and splits long unbroken tokens (URLs, paths, shell commands) into width-sized chunks; `theme::truncate_visible` truncates ANSI-styled lines without dropping escapes; `rounded_box` uses it so styled lines never overflow the border. Unit tests cover long-token wrapping, newline preservation, and ANSI truncation.
- Permission dialog: shows `tool <NAME>`, then the full command/URL (not the 100-char inline label), wrapped with a `$` prompt for Bash, capped at 14 lines with a +N note, followed by the reason and `Yes / Yes, and don't ask again this session / No (default)`. Live 84-column tmux test with `curl -sL "http://export.arxiv.org/api/query?search_query=all:%22context+rot%22&start=0&max_results=1"` kept the entire URL inside a perfectly aligned lavender box (`docs/screenshots/permission-dialog.png`).
- `AskUserQuestion` option labels now wrap inside the dialog.
- WebSearch resilience: DuckDuckGo HTML/lite remain primary (8s per-request timeout), with Bing RSS and arXiv Atom fallbacks; research-like queries (including `llm`, `paper`, `benchmark`, `research`, `arxiv`) use arXiv; results are deduplicated and post-filtered by allowed/blocked domains; errors now name the backend. Parser tests cover Bing RSS (including CDATA and escaped markup), arXiv Atom, and domain filters. Live test: DuckDuckGo was unreachable in this environment; `WebSearch("Rust programming language")` still returned 8 live Bing results, rendered as a compact numbered list with amber numbers, bold titles, dim URLs, two-line snippets, and `… +4 more results (use --verbose for more)` (`docs/screenshots/websearch-result.png`).
- WebFetch output: extracts the page `<title>` and renders a compact header (`Fetched host/path · content-type · chars`), bold title, and 3 readable excerpt lines with a +N note; verbose mode shows the prompt and 12 lines. Live Chroma context-rot fetch verified (`docs/screenshots/webfetch-result.png`).
- More dedicated tool renderers: `Glob` (count + path list), `Grep` (count + styled path:line matches), and `Skill` (single loaded-status line); `Agent` result now uses the `⎿` rail.
- New `/research <QUESTION>` slash command (31 built-in commands total) and new read-only built-in `researcher` subagent (8 built-in agents total; allowed in plan mode). `/research` with no arguments printed the usage error; `meccha agents` listed `researcher`; a live headless run delegated to the `researcher` Agent, which used WebSearch and returned a one-sentence answer with a URL.
- README updated (permission box sample, `/research`, `researcher` agent, WebSearch fallbacks, tool/agent tables) and screenshots refreshed: `permission-dialog.png`, `slash-palette.png`, new `websearch-result.png` and `webfetch-result.png`.

Limits: the live permission capture was at 84 columns and the WebSearch/WebFetch captures at 112 columns (truecolor); 256-color and other widths were not screenshot-reviewed. arXiv fallback was unit-tested with Atom fixtures and exercised live through WebSearch/headless runs, but DDG success path was not observable because DuckDuckGo timed out from this network.

## Context loading and plugins

- `--cwd target/e2e/context doctor --json`: loaded `.meccha/MECCHA.md`, 1 skill, 1 command, 7 agents (6 built-in + 1 custom).
- Project memory prompt returned `PROJECT_MEMORY_MARKER_123`.
- `--agent echo-persona` (tools: Read, Glob) replied with `PERSONA_MARKER_777` and confirmed Write was unavailable.
- Plugin directory with `skills/plugin-skill/SKILL.md`, `agents/plugin-agent.md`, and `commands/plugin-cmd.md` loaded correctly via `--plugin-dir` (after fixing relative path resolution to use the invocation directory).
- `--agents '{"inline-agent":{…}}'` appeared in `agents --json`.
- `--bare doctor --json`: 0 memory files, 0 skills, 0 commands, 6 built-in agents.
- `--setting-sources project` skipped user sources while still loading project/ancestor memory and lessons.
- Inline `--settings '{"autoVerify": false, "model": "crucible"}'` produced `auto_verify:false` and accepted model in `doctor --json`.
- Settings `env`: setting `env.MECCHA_SETTINGS_ENV_TEST=ENV_FROM_SETTINGS` and asking the agent to run Bash `printf "%s" "$MECCHA_SETTINGS_ENV_TEST"` returned `ENV_FROM_SETTINGS`, confirming settings env is inherited by tool children.
- Relative path bug found and fixed: `--add-dir` and `--plugin-dir` were previously resolved relative to `--cwd`; they now resolve relative to the directory Meccha was invoked from. `--add-dir` write tests passed after the fix.

## Packaging after the move

- Project moved to `/home/wsl/meccha/meccha`; a full text scan of the project found no old-branding references or old-path references.
- Old `target/` directory removed. Rebuilt from the new path with Rust 1.100.1: `cargo test` passed 32/32 tests and `cargo build --release` produced `target/release/meccha` (7.6 MB).
- `./target/release/meccha --version` reported `meccha 0.1.0`.
- Published as a private GitHub repository named `Meccha` with description, topics, README visuals, and release tag `v0.1.0`. No contributors or co-authors were added; the repository owner is the only account with access.

## Not verified / limits of this run

- Hosted Anthropic or OpenAI endpoints were not exercised; all live model tests used the local Arcane server with keyless auth.
- MCP HTTP was tested against a local mock implementing Streamable HTTP JSON and SSE responses, not against a third-party server. Legacy GET-stream-only SSE MCP servers are not supported.
- Visual review covered truecolor Chromium-rendered captures of tmux ANSI frames at 112 columns. The 256-color fallback, other terminal widths, Windows Terminal, macOS Terminal, and resizing while a prompt is active were not screenshot-reviewed.
- Windows and macOS were not tested.
