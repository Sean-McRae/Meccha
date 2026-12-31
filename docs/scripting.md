# Scripting

Meccha answers once and exits when it is asked with `-p`, when something is
piped in, or when its output goes somewhere else than a terminal.

```bash
meccha -p "Summarize this repo"
git diff | meccha -p "review this" > review.md
meccha -p --output-format json "…" | jq -r .result
```

## What it may do

In headless mode, anything that needs approval is denied unless you pass `--allowed-tools`, a permission rule, `--permission-mode acceptEdits`, or `--permission-mode bypassPermissions`. What was denied is named on stderr after the answer, in every output format, together with the options that would allow it, and listed under `permission_denials` in the `json` and `stream-json` result. The exit code stays `0`: check that list when a script depends on the action.

`AskUserQuestion` is not available here: the model takes the best-supported choice and says so.

## Input and output

When stdin and stdout are both a terminal and `-p` is absent, Meccha opens an interactive session; a prompt argument becomes its first turn. Otherwise it runs once and exits (print mode): with `-p`, when stdin is piped, or when stdout is redirected.

In print mode the prompt comes from the arguments, stdin, or both. Piped stdin alone is the prompt. Next to a prompt argument it is added after it (`git diff | meccha -p "review this"`); if stdin stays open but sends nothing for 3 seconds, Meccha notes that on stderr and runs without it. With `--input-format stream-json`, it reads one JSON user message per line; consecutive messages share one session.

For a program that wants the whole session and not only answers there is `meccha live`: an interactive session with one JSON object per line both ways, for as long as its input stays open. It sends the events of stream-json with partial messages, and asks for permission, puts questions, can be steered, stopped and switched to another mode or model in the middle of a turn, and runs every slash command, with the result as Markdown and as facts to lay out. The desktop app is built on it; [A live session over a pipe](LIVE.md) has every line.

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
