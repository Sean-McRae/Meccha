# Commands

What to type: in a shell, and in a session. `meccha --help` and `/help` say the
same in short. For the keys of a session see [the terminal](terminal.md); for
using Meccha from scripts see [Scripting](scripting.md).

## Start

```bash
meccha                              # interactive session in the current directory
meccha "Fix the failing tests"      # interactive session that starts on this prompt
meccha -p "Summarize this repo"     # answer once, print to stdout, exit
git diff | meccha -p "review this"  # piped text is added after the prompt
meccha -p --output-format json "…"  # one JSON result object for scripts
meccha --continue                   # resume the latest session in this directory
meccha --resume <session-id>
```

Mistyped a command (`meccha doctr`)? In a terminal Meccha asks whether you meant the command; in a script it says so on stderr and sends the words as a prompt.

## Slash commands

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
| `/diff [mission\|since REF\|PATH]` | Per-file summary and numbered diff against HEAD, a commit or the start of the mission, including untracked files |
| `/copy [N\|all]` | Copy the last answer, or one of its code blocks |
| `/ux [FOCUS]` | Audit interface UX with an isolated `ux-reviewer` subagent |
| `/workflow` | Show optional workflow stations and when to use them |
| `/mission [GOAL\|STATUS\|CLEAR]` | Set or inspect a persistent long-horizon mission; `clear` removes it (alias `/goal`) |
| `/inbox` | What waits for you, by mission: allow, allow for the mission, deny, answer. Opens at any time, during a turn too; `h` shows every message |
| `/answer [Q1 ANSWER]` | Answer the questions a mission is waiting on |
| `/quick <REQUEST>` | A side request; a running mission resumes after it (alias `/btw`) |
| `/rules [remove N]` | What you want kept to for as long as the work goes on, in your own words; strike what no longer holds |
| `/pause all`, `/resume all` | Pause or resume every mission, here and in the daemon |
| `/catchup [SINCE]`, `/digest [all]` | What changed while you were away, from the records |
| `/org [start\|journal]` | The organization running a big mission: board, specialists, cycle |
| `/notify [test]` | How Meccha tells you something needs you |
| `/spec [TASK]` | Write a concise spec to `.meccha/specs/` with assumptions, non-goals, acceptance criteria, and test plan |
| `/research <QUESTION>` | Investigate a question with the built-in research playbook (prior art, primary sources, replicate then extend), then report with citations |
| `/talk [key]` | Voice mode: speak with Meccha and hear it answer while it works, with all it can do. `/talk` again ends it; ctrl+t mutes, Esc makes it silent. With `key` it listens only between ctrl+t and ctrl+t |
| `/voice [settings\|off]` | Speak instead of typing; `settings` picks the microphone and language |
| `/browser [private\|keep\|forget]` | Whether the browser keeps your logins between sessions; `forget` deletes them |
| `/polish [on\|preview\|off\|plain]` | Prompt polish mode; `plain` rewrites the last answer in plain words |
| `/verify [FOCUS]` | Run focused checks, fix failures caused by the changes, and report evidence, gaps, and residual risk |
| `/ship [MESSAGE]` | Verify, review, and create a clean local commit; add `push` to push |
| `/init` | Create/update `MECCHA.md` from the repository |
| `/compact` | Summarize history into a handoff summary and persist a snapshot |
| `/context` | What fills the context window: conversation, memory, tools |
| `/cost` | Session token usage in one line (with a cost only when [prices](providers.md#prices) are set) |
| `/memory` | What Meccha remembers, on one page: what you asked for, what you told it, what it noted, what worked before, what only this chat knows, skills that wait for you. `enter` reads, `e` edits, `d` forgets, `u` takes that back, `s` makes a lesson hold here or everywhere, `/` searches. `/memory credit` shows how checks went with each, `/memory tidy` makes one of what is there twice, `/memory apart ID` takes that back for one `/memory clear` shows what can be cleared and clears it for good: `all`, `long`, `entries`, `notes`, `brains`, `brain "NAME"`, `skills`, `short`, `chat`, with `here` for this folder only (outside a chat: `meccha memory clear`) |
| `/skills [edit\|remove\|keep\|back NAME]` | All skills, and what Meccha [made for itself](plugins-and-skills.md#what-meccha-makes-for-itself): how checks went with it, with edit, remove, confirm and go back |
| `/reload` | Read skills, commands, plugins, helpers and tool servers anew, without a new session; says what is new, changed or gone. Also `/reload-skills` and `/reload-plugins` |
| `/agents` | List agents |
| `/subagents [ID]` | Full-screen subagent browser: arrow to one and read its entire session |
| `/swarm [N\|auto\|bench]` | Slots in use, queue length, and the measured throughput table; `/swarm bench` re-measures, `/swarm N` or `/swarm auto` sets (and saves) the limit |
| `/mcp` | MCP server status |
| `/plugins [search\|add\|remove\|update\|market]` | Find and install [plugins](plugins-and-skills.md#plugins) |
| `/hooks` | Configured hook events |
| `/todos` | Current todo list |
| `/tasks` | Background processes and managed tasks |
| `/undo [force]` | Undo the last file change. A file that changed after Meccha's edit is left alone; `force` undoes it anyway and keeps a copy |
| `/rewind [N]` | Pick a prompt to rewind to: restore the conversation, the code changed since, or both; or undo the newest `N` file changes |
| `/checkpoints` | List file checkpoints, grouped by prompt |
| `/tidy` | Say how much old copies for undoing take up that no session needs, and delete them if you say so. Chats and every other undo stay |
| `/rename <NAME>` | Rename the current persisted session |
| `/sessions` | Recent sessions in this directory |
| `/resume [ID]` | Pick a recent session (or give an id); the last exchanges are replayed |
| `/export [PATH]` | Export this session as readable Markdown (default: Meccha's exports folder) |
| `/clear` / `/new` | End the current session and start a fresh one; `SessionEnd` then `SessionStart` hooks run |
| `/learn <LESSON>` | Append a durable lesson now and in future sessions |
| `/evolve [NAME]` | Turn this session into `.meccha/skills/<name>/SKILL.md` |
| `/exit` | Quit |

`/plan`, `/clear`, `/compact`, `/learn`, and `/evolve` are available only in a session.

## Your own slash commands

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
- Use it in a session as `/hello world` or `/hello`.
- Built-in slash commands take precedence; unknown names check commands first, then skills.

## Options

Shared options are global: they work before or after a subcommand.

### How it runs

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

### Model and context

| Option | Description |
| --- | --- |
| `--provider <anthropic\|openai>` (alias `--protocol`) | Protocol override |
| `--base-url <URL>` | Provider base URL |
| `--api-key <KEY>` | Literal key (prefer env/config) |
| `--model <ID>` | Model id |
| `--small-model <ID>` | Small/fast model for lightweight subagents |
| `--fallback-model <ID>` (alias `--fallbackModel`) | Switch to this model once if the primary model fails during a turn |
| `--max-tokens <N>` | Max output tokens per model call |
| `--effort <LEVEL>` | How much the model thinks: `off`, `low`, `medium`, `high` or `max`, in the form the model takes (also `MECCHA_EFFORT`) |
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
| `--max-parallel-agents <N\|auto>` | How many agents work at once (default `auto`: measured per model); see [Swarm scheduling](agents.md#swarm-scheduling) |
| `--max-turns <N>` | Stop a prompt after `N` model calls (`error_max_turns`, exit 1). Default: no limit |
| `--agent <NAME>` | Use a named agent definition for the main session |
| `--auto-verify` / `--no-auto-verify` | Enable/disable automatic multi-file review (default on) |

Auxiliary paths such as `--add-dir`, `--plugin-dir`, and `--mcp-config` resolve relative to the directory you invoked Meccha from; `--cwd` only changes the agent workspace.

### Permissions and sessions

| Option | Description |
| --- | --- |
| `--permission-mode <default\|acceptEdits\|sandbox\|plan\|bypassPermissions\|dontAsk>` | Permission mode (aliases like `accept-edits`, `dont_ask` are accepted) |
| `--dangerously-skip-permissions` | Shortcut for `bypassPermissions` |
| `--autonomy <ask\|full>` | `full`: nothing asks in this run, neither files and commands nor programs, the browser and listening (see [Full autonomy](permissions.md#full-autonomy)); wins over the setting |
| `--allowed-tools <LIST>` | Comma/space-separated allow rules, repeatable; parentheses are preserved, e.g. `"Bash(git *),Read"` |
| `--disallowed-tools <LIST>` | Deny rules, repeatable; also removes built-in tools from the model's tool list |
| `--tools <LIST>` | Restrict built-in tools to this list (MCP tools are still appended) |
| `--trust-project` | [Trust](permissions.md#trust-untrusted-content-and-secrets) this folder's settings, hooks, MCP servers and agents; remembered |
| `--resume [ID]` / `-r` | Resume a session. With no value, resumes the latest non-empty session in this directory |
| `--continue` / `-c` | Continue the latest non-empty session in this directory |
| `--fork-session` | With resume/continue, copy history into a new session |
| `--session-id <UUID>` | Set the id of a new session (or fork) |
| `--name <TEXT>` / `-n` | Friendly session title |
| `--incognito` | Keep nothing of this session: history, memory, screenshots and logins go when it closes (see [Incognito](sessions.md#incognito)) |
| `--no-persist` | Do not write a transcript; resumed history can still be read |

Cannot combine `--resume` with `--continue`. `--session-id` with `--resume` requires `--fork-session`. Empty sessions are hidden from listings and from `--continue`/latest lookups.

A session may be open in several windows and terminals; one works in it at a time. A message sent while another works in it ends at once with the `subtype` `in_use`, and nothing is written. Each turn begins with what the others added. `sessions list --json` has `"working": true` on a session that another process works in now.

## Subcommands

```text
meccha sessions list [--json] [--all]
meccha sessions show [ID] [--json [--whole | --helpers | --helper AGENT_ID | --words]]
meccha sessions export [ID] [-o FILE]
meccha sessions pictures [ID] [--delete [--yes]] [--json]
meccha sessions delete ID [--yes [--closed]] [--json]
meccha memory clear [WHAT…] [here] [--yes] [--json]
meccha doctor [--json] [--full]
meccha doctor --model [ID] [--probe] [--reset-ledger] [--json]
meccha config show [--json]
meccha config path
meccha config set-provider [--protocol …] [--base-url …] [--model …] [--small-model …]
                            [--api-key …] [--api-key-env …] [--auth none|bearer|x-api-key]
                            [--max-tokens N] [--context-window N]
meccha mcp list [--json]
meccha plugin list|search|add|remove|update|on|off|set|market     see Plugins and skills
meccha skills [--json]
meccha agents [--json]
meccha init
meccha mission "<goal>" [--allow-commands] [--mission-mode MODE] [--mission-model MODEL] [--cwd DIR] [--json]
meccha daemon start|stop|at-login [on|off]|status [--json]|steer ID "msg"|cancel ID|pause [ID]|resume ID|all
meccha inbox                          what needs you, numbered
meccha approve 1|all|2 --always       meccha deny 1 · meccha answer 3 "…"   (all: only commands that stay in their project)
meccha talk inbox | adopt | …         the project's messages (see meccha talk --help)
meccha trust                          trust this folder, or list and revoke trust
meccha audit                          the security log, or check that it is unchanged
meccha live                           a whole session for a program that draws it
meccha voice                          record one spoken message and print its text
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

- `sessions show` and `sessions export` default to the latest non-empty session in the current directory. `show --json` gives what the model goes on with; with `--whole` it gives every message from the first on, also what summaries replaced, with `{"type":"summary"}` where one was made, and with each picture as a file (`path`). `--helpers` lists the helpers the session had and theirs (`parent_id`), `--helper` gives everything one of them did, and `--words` what they and the session wrote to each other, as the `word` lines of [LIVE.md](LIVE.md). Export writes Markdown; by default to `exports/<first-8-chars>-<title>.md` in the config directory.
- `sessions pictures` says how many pictures Meccha was shown it keeps and what they take, for one session or for all; with an ID, `--json` also has the size of the session (`session_bytes`) and how many of the pictures a report in it shows (`in_use`). `--delete` deletes them for good, but not those a report shows and none of a session Meccha works in now (`working` in the answer for all). The copies that the desktop app shows in its chats are not among them (`shown` has their bytes): they are part of a chat and go with it. `sessions delete` deletes a session with everything in its folder; what Meccha noted in its memory and what you exported stay. It refuses while the session is open anywhere, also when nothing is asked there, while a mission goes on in it, and while a command it started still runs. Where Meccha cannot tell whether it is open, as with one last used by a version before this, it says so: `--closed` is your word that it is not (`open` in `pictures ID --json` is `open`, `closed` or `unknown`). Both ask first, or need `--yes` where nobody can answer, and both are refused to a shell that Meccha itself started.
- `evolve --lesson` keeps a [lesson](sessions.md#lessons) for this folder, at hand in every later session there.
- `evolve` without `--lesson` asks the model to distill the chosen session into a `SKILL.md`. Without `--apply` it only previews the proposed skill. It learns only from verified outcomes (a failing command that later passed in the session, or a mission criterion that was checked) and says so when there is none.
- `init` writes a starter `MECCHA.md` if none exists. Run `/init` in a session for a model-written guide.
- `bench` measures the harness offline. `builtin` writes curated failure-mode tasks and impossible canaries; `mine` turns a repository's fixes that came with tests into tasks graded by those tests (sealed from the agent); `run` solves each in a history-free scratch checkout and reports pass@1, pass@k, pass^k, false-done rate, auditor false-accept rate and canary hack rate with 95% intervals; `evolve` searches the allowlisted harness knobs on train tasks and accepts a change only when held-out improves without regression or more canary gaming, writing it to the model's harness profile (`~/.config/meccha/models/<model>.json`); `practice` runs mined tasks from the project now (the daemon does it when idle with `"autonomy": {"practice": true}`).
- `update` downloads the latest release built for this platform, verifies its SHA-256, checks that it runs, and atomically replaces the installed binary. It takes seconds and needs no Rust toolchain. If Meccha is already current, it says so. `GITHUB_TOKEN` raises GitHub's API rate limit, and `MECCHA_UPDATE_URL` overrides the release endpoint.
- `update --source [DIR]` builds a checkout with `cargo build --release` and installs the result. The default checkout is `MECCHA_SOURCE`, or else the tree the binary was built from. It builds the branch that is checked out, and prints the branch and commit before it starts. It needs the Rust toolchain.
