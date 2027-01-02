# Agents

The main agent can hand parts of the work to subagents with a clean context.

Subagents run with their own context and return only a final report. They can start subagents of their own, as deep as the work needs; only work that three in a row handed on untouched is refused. When a batch has multiple tool calls and at least one is `Agent`, the ready calls run concurrently; batches made only of read-only tools (`Read`, `Glob`, `Grep`, `WebFetch`, `WebSearch`, `ToolSearch`, MCP resource reads, task reads, `BashOutput`) also run concurrently.

What the `Agent` tool can do:

- **Structured results:** pass `output_schema` with a JSON Schema and the subagent's final answer is validated and retried up to 2 times, returning machine-readable JSON.
- **Resume:** every result ends with `[agent_id: …]`. Call `Agent` with `resume` set to that id and a new prompt to continue the same subagent with its saved conversation (`messages.json` under the session's subagent folder).
- **Skill preloading:** custom agents can list `skills:` in frontmatter, and any `Agent` call can pass `skills: [...]`; full skill instructions and base directories are injected into that subagent's context.
- **Per-agent memory:** each agent type has its notes on the folder, in `agent-memory/<agent-name>.md` beside [Meccha's own](sessions.md#memory). Existing notes are loaded into its prompt; writable agents may update the file with durable findings (`memory: false` opts out in an agent definition).
- **Shared long-horizon ledger:** subagents receive the parent session's persisted mission/task ledger as context and share the same ledger state, so delegated work sees open criteria, todos, and tasks.
- **No step limits by default:** agents and subagents run until the task is done, for as long as it takes. A custom agent's `max-turns`, an `Agent` call's `max_turns`, or `--max-turns` can opt into a cap (a subagent's cap never exceeds the session's).

- **Background agents:** `run_in_background: true` returns the agent id immediately and the parent keeps working. The report arrives in the parent's conversation at its next step as an `<agent-report id=… description=… status=…>` message; `AgentWait` waits for the next report (or, with `ids`, for all of those) and `TaskStop` cancels one. A turn never ends while its background agents still run: if the model answers with agents outstanding, Meccha waits for the next report, delivers it, and continues. Esc stops all of them.

## Agents that talk to each other

The main agent, its helpers and theirs are one team while they work. Each is told who else is at work and on what, by a short name: `main`, `h1`, `h2` and so on. With the `Tell` tool any of them writes to any other, or to all around it. You see every word in the chat, on both sides.

- **When it is read:** before the reader's next step. With `now` it also interrupts what the reader is thinking.
- **Nothing is lost.** If the reader ends without having read it, whoever wrote it is told; if that one has ended too, the agent that started the reader is.
- **Whoever waits gets its turn back.** The main agent that waits for a helper goes on when a word comes, and the helper keeps working. A helper that waits for a helper of its own reads when that one has ended.
- **Waiting for an answer** (`answer`) lends the agent's slot to others. It ends with the answer, when the one that was asked ends, waits for helpers itself or gives no sign for ten minutes, and when you write.
- **First views** (`first`): agents that share a question each write down what they think before they know what the others do. Meccha holds the views back until all are there and then hands them out together. One that has ended, or stands still, is not waited for; the others are told whose view is missing.
- **A word from an agent is not yours.** It is marked as an agent's, allows nothing, and is not remembered as something you said.
- **Agents that judge alone hear nothing:** the reviewers and the critic, also when an agent sent them, auditors, and agents that work on the same task side by side to be compared. What they found comes to whoever sent them, as their report.

Missions have a lasting record beside this, with threads that are acknowledged: `/inbox` shows it.

## Swarm scheduling

The model may spawn as many subagents as are useful; only N agents work at once and the rest wait in a first-come, first-served queue, taking a slot as one frees up or as those at work take turns (1000 queued agents cost almost nothing). Every agent holds one slot while it works, the main agent included. An agent that waits on its own subagents (a synchronous `Agent` call, `AgentWait`, or the end of a turn with background agents running) lends its slot to them and takes it back, ahead of fresh agents, when they report. A subagent whose command, page or download takes a while lends its slot too, so one agent's test run does not keep the model idle; it holds on for about as long as the server would need to read again what it forgets in a switch, so short commands cause no switching. Nested trees therefore never deadlock, even with N = 1.

N comes from `max_parallel_agents` (config), `--max-parallel-agents`, or `/swarm N`. With `auto` (default), the first time a local model needs more than one agent at once Meccha measures it: 1, 2, 3, 4, 6, 8… short answers at once, up to 64, for as long as each step brings more tokens a second in total, and shows one line such as `Parallel agents: 3 (41 tok/s total; 1→18, 2→31, 3→41, 4→40)`. Time is counted from the first streamed token, so queueing on a busy shared server does not skew it. Results are cached per endpoint and model in `<config dir>/swarm.json`; `/swarm bench` re-measures. Hosted APIs (any non-local endpoint) are never measured, because that costs money: they begin with 8, and fewer or more follow from what the service answers. In `stream-json` output each scheduling change is a `{"type":"system","subtype":"subagent_state","agent_id":…,"state":"queued"|"running"|"waiting"}` record; `--verbose` prints them to stderr.

## Built-in agents

Beside the tools named here, most of them can also search memory, the session log and the code map.

| Name | Default tools | Model | Purpose |
| --- | --- | --- | --- |
| `general-purpose` | All | Main | Multi-step coding/research with a clean context |
| `Explore` | Read, Glob, Grep, WebFetch, WebSearch | Small | Fast read-only codebase exploration |
| `Plan` | Read, Glob, Grep, WebFetch, WebSearch | Small | Architecture and implementation planning |
| `security-auditor` | Read, Glob, Grep, Bash, WebFetch, WebSearch, ToolSearch | Main | Authorized security/vulnerability research: attack surface, data flow, validation, severity-ranked evidence-backed findings |
| `code-reviewer` | Read, Glob, Grep, Bash | Main | Severity-ranked review of diffs/edited files |
| `critic` | Read, Compare, Watch, Glob, Grep, Bash, WebSearch, WebFetch, Browser | Main | Judges a finished result with fresh eyes against the request and real examples |
| `researcher` | Read, Glob, Grep, WebFetch, WebSearch | Main | Read-only web research: cited brief, cross-checked claims, open questions |
| `ux-reviewer` | Read, Glob, Grep, WebFetch, WebSearch | Main | Interface review: hierarchy, contrast, copy, accessibility, interaction polish |
| `test-runner` | Read, Glob, Grep, Bash | Main | Runs tests/build/lint/runtime checks and reports exact evidence and diagnostics |
| `file-picker` | Read, Glob, Grep | Small | Ranks relevant files for a request |

## Your own agents

An agent is a file (`.meccha/agents/<file>.md` or `~/.config/meccha/agents/<file>.md`):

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

## Automatic review

It is on by default (`--no-auto-verify` turns it off). After a turn edits two or more distinct files in a git repository, an isolated `code-reviewer` subagent gets your request, the edited files and the commands that worked, checks the change once by running it, and answers whether you can rely on it. In a session with you at the prompt it runs beside it: the answer is there and you can go on at once. Your next message stops a review that is still going (its files join the next one). When it finds something, one line above the prompt says so and the findings go to Meccha with your next message; nothing starts by itself. With nobody there to read them later (`-p`, missions, the daemon) the review is part of the turn: defects it confirmed are fixed in it, and a change that holds ends it.
