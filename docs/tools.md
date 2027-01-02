# Tools

What the agent works with. You never have to name a tool; this page is for
writing rules, agents and commands that do.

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
| `BashOutput` | Status, elapsed time, and new output of a background Bash task since the last check; `wait` blocks until the command ends, or falls silent after new output |
| `WebFetch` | Fetch an HTTP(S) URL and convert HTML to readable text; `pictures` saves the page's pictures at full size and shows them on one numbered sheet, as it does for `WebSearch` |
| `WebSearch` | Search the web without a key or setup: ordinary search pages in a browser of its own, search services beside them, and open archives when those have nothing, merged and ranked. Queries go to the search pages (Bing, DuckDuckGo, Brave, Google, Mojeek, YouTube, GitHub), the services (Exa, Parallel, Firecrawl, Mwmbl, Marginalia) and the archives (Wikipedia, arXiv, Crossref, Stack Exchange and others); `research.backends` in the config picks which |
| `Compare` | Hold a picture, 3D file, sound, text, data file or folder against the real thing, or against several real examples: how close, where it differs, what to fix first |
| `LookUp` | Finds and opens the real things a request rests on before the work starts |
| `Paint` | Paint a picture at its exact final size from layers (a sprite, icon, texture or illustration): each shape lit and shaded, or painted the way a real piece is painted; `trace` opens a real picture as such a scene, to study it or to change one of your own |
| `Mark` | Show where something is in a picture: a box, circle, arrow, highlight, number, label or an enlarged part; or cover what others must not read, for good. Works on any picture file and on every picture `Computer` and `Browser` showed in this chat, also when what it showed is long gone |
| `Record` | Film windows, the browser's page, Meccha's own terminals, one screen or all of them while Meccha works there, one after the other or side by side, as an .mp4 with chapters, close views, marks and spoken sentences. Thinking time is left out unless you want real time. What the computer plays is in it only if you ask for that; it is everything that plays, never a microphone. Needs ffmpeg |
| `Agent` | Run an isolated subagent and receive only its final report; `run_in_background` returns an id at once and delivers the report later |
| `AgentWait` | Wait for background subagents and return their reports: the next one to come, or all of the given `ids` (optional `timeout_s`) |
| `Tell` | Write to another agent at work on the same request (`to`: its name, or `all`). It reads it before its next step; `now` interrupts what it is thinking, `answer` waits for the answer, and `first` is held back until each has given its own view. See [Agents that talk to each other](agents.md#agents-that-talk-to-each-other) |
| `Skill` | Load a skill's full instructions by name |
| `Plugins` | Look for a [plugin](plugins-and-skills.md#plugins) that would make the result better, and ask before installing it |
| `TodoWrite` | Replace the session todo list |
| `TaskCreate`, `TaskGet`, `TaskList`, `TaskUpdate`, `TaskStop` | Managed task list plus background process and background subagent stop; managed tasks persist across resume |
| `GoalUpdate` | Persistent long-horizon mission ledger: goal, criteria with evidence, facts, artifacts, blockers, next steps |
| `AskUserQuestion` | Ask one to four multiple-choice questions. With no answer in five minutes (`missions.questionDeadlineSecs`) the work goes on with the best-supported choice, and says which and why; what cannot be undone is left for you. Unavailable headless |
| `EnterPlanMode`, `ExitPlanMode` | Enter plan mode or request approval to leave it |
| `ListMcpResourcesTool`, `ReadMcpResourceTool` | List/read resources across connected MCP servers |
| `FieldNotes` | Sourced, searchable notes on what a domain taught the agent (methods, tools, gotchas, key sources), kept across sessions |
| `Consult` | Ask a stronger configured model with the current context (present only when a different model is configured) |
| `ToolSearch` | Finds, in plain words, what Meccha can do and how it works: tools that are not in the list (built-in or MCP), what a person starts with a slash and how the agent does the same, and the documentation of this version. The best match comes whole and can be used at once, others in a line; where nothing fits it says so, and what to try instead. `select:Name1,Name2` gives exact names; a tool found in mid-session is called through it |
| `Browser` | A real Chrome over CDP with a full set of endpoints and actions: `navigate`, `state` (the page as controls and text), `find`, `read`, `click`, `input`, `fill` (a whole form), `scroll`, keys, mouse and touch, tabs, frames, dialogs, uploads and downloads, `shot` (returned as an image), HAR, network log, `play` (timed input, answered with pictures); each action replies with what changed; `help {about}` explains any of them |
| `History` | Search and quote the whole session log by citable id (`h:<session>:<n>`, `call:<id>`), including what compaction summarized |
| `MemorySearch` | Search what Meccha remembers: notes, findings, dead ends, decisions, earlier sessions |
| `CodeMap` | A ranked map of a repository's definitions, for orientation in unfamiliar code |
| `Talk` | Durable messages between agents and with you: asks, handoffs, findings (present only when there is someone to talk to) |
| `Lsp`, `CodeSearch` (deferred) | Definitions, references, renames and diagnostics from language servers; find code by describing it |
| `SymbolEdit`, `AstGrep`, `ApplyPatch` (deferred) | Edit a function or class by name, rewrite by syntax pattern, or apply a multi-file patch |
| `TestImpact` (deferred) | Which tests a change most likely affects and the command to run them; `run` reports pass, fail and regressions |
| `Debug` (deferred) | A real debugger (debugpy, lldb, gdb, dlv): breakpoints, stepping, locals |
| `Rehearse` (deferred) | Run a command on a copy of the work folder and see what it would change there, in git too; the real folder stays as it is. What a command does outside the folder is not rehearsed |
| `Checkpoint`, `DepSource` (deferred) | Named restore points; read the source of the exact dependency version in use |
| `Terminal` (deferred) | Persistent PTY sessions; hand the keyboard to the user and back (Ctrl+]) |
| `Monitor` (deferred) | Watch a command, file, glob, socket or background task, optionally until a line appears |
| `Script` (deferred) | Run JavaScript (QuickJS) that calls the agent's tools through the permission engine |
| `Repl` (deferred) | Persistent Python and Node sessions |
| `Worktree`, `BestOf` (deferred) | Isolated git worktrees for subagents, with diff and checked merge; run N attempts and keep the one that passes |
| `ContextStatus`, `Handoff` (deferred) | How full the context is; hand off to a fresh context with a written summary |
| `Computer` (deferred; where there is a desktop) | Works any program on the desktop: screenshots, mouse and keyboard (X11, WSL/Windows, macOS; on Wayland controls by name only, the rest with the person's own mouse) |

What these tools may touch is described in [Permissions](permissions.md); the browser and the desktop have [a page of their own](computer-and-browser.md).

## Looking first, comparing, and keeping what worked

One attempt shows a model's floor, not its ceiling. Most of the distance to a result that stands beside the best is method, so Meccha brings the method to whichever model you run:

- **It looks before it starts.** When a request rests on something real (a game's art, a paper's style, a library's current API), Meccha finds that thing on the web and puts it in front of the model before the first step: pages, and for anything visual the original pictures, saved as they are, with what they have in common measured. Work starts with the first sight of it; the rest arrives while it goes on. It is skipped for work that needs nothing from outside, and searches only when web search is allowed without asking. `/config` turns it off (`"lookFirst": false` in your config). Before the work the model also asks itself whether it could do it as well as the best people. If not, it gets what is missing by its own judgement: it reads, watches, listens and tries things out, or lets helpers work on it too.
- **It measures instead of admiring.** `Compare` holds a result against the real thing: pictures, sound, text, data, whole folders. Against one reference it says how close the two are and what to fix first. Against several real examples it says where the result falls outside what they share, which is how something original is made to belong with them. A judge can ask for the same row unlabelled and say which one is odd before knowing.
- **The maker is not the judge.** The built-in `critic` agent gets the request, the result and the examples, and returns at most five differences, biggest first.
- **What worked is kept.** As soon as a real check proves a result, Meccha writes down the steps that led there, on this machine only and without asking a model. Work that is broken off later leaves that much. Similar work later starts from it, whichever model does it, and one that stops helping is dropped. `/memory` lists what was kept and forgets any of it; `/config` turns it off (`"memory": {"keepMethods": false}` in settings). A project's settings can keep its own work out, but not turn it on for you.
