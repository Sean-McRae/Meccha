# Hooks and MCP

Hooks run your own commands at set moments. MCP servers give the agent more
tools. A folder's own hooks and servers count only after you
[trust the folder](permissions.md#trust-untrusted-content-and-secrets).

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
- Other non-zero exit codes: warning only (shown with `--verbose`).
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

`type: "command"` and `type: "http"` hooks run (`http` uses `url` and `timeout`). With `"async": true` a command hook is started and not waited for, so it cannot block or answer. `args` starts the command as a program, without a shell, and `if` holds a [permission rule](permissions.md#rules): the hook runs only for the calls it matches. `prompt`, `agent` and `mcp_tool` hooks do not run and are named in a warning; so are hooks on moments that are not in the table above. Matchers accept a regular expression or a wildcard pattern.

Settings `env` is applied to the process before hooks, MCP stdio children, and Bash run, so hook scripts and commands inherit it. Plugin hook commands can use `${MECCHA_PLUGIN_ROOT}`.

## MCP servers

A server that is added to your own `mcp.json`, or that comes with a plugin, starts in the running session. Meccha can also write and connect one itself; see [Plugins and skills](plugins-and-skills.md#what-meccha-makes-for-itself). One that does not run says why, with the last of what it wrote.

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
- **Streamable HTTP**: `type` `http`, `sse`, or `streamable-http`, or any server with a `url`; JSON and `text/event-stream` responses, custom headers, `Mcp-Session-Id` propagation, and protocol version `2025-06-18`. Servers that only offer the older GET stream (SSE) are not supported and are named in a warning at the start; Meccha does not open a long-lived GET stream.
- `${VAR}` placeholders in `command`, `args`, `env`, `url`, and `headers` are expanded from the process environment (including settings `env`). `${VAR}`/`$VAR` expansion is intentionally not applied to arbitrary inline scripts beyond these fields.
- Disabled servers are skipped. Connection failures become warnings and appear in `doctor` and `mcp list`; one bad server does not prevent startup.
- Server statuses: `mcp list --json` returns `servers`, `tools`, and `warnings`. `doctor --json` includes `mcp_ok`, `mcp_servers`, and `mcp_configured`.
- Resources are accessed with `ListMcpResourcesTool` and `ReadMcpResourceTool`. Tool results include text, image placeholders, embedded resources, resource links, and `structuredContent`.
- When more than 12 MCP tools are connected, Meccha exposes only `ToolSearch` plus the tools loaded in this session; `ToolSearch` returns matching schemas and makes those tools available on the next model call.
