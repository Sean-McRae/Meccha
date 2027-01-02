# Model adaptivity

Meccha adapts to the model and the server it talks to from data, never
from model names in code (a test fails the build if code outside the
table compares model names). Everything is decided once, at session
start, so the system prompt, the tools and the effort never change under
the server's prompt cache.

## Profiles (`assets/models.json`, `src/models/`)

One table, embedded in the binary, holds `defaults`, `tiers`, `servers`
and `models`. A profile is resolved per model as RFC 7386 merge patches,
each leaf remembering the layer that set it:

1. `default`
2. `server:<name>`: detected by host, port, `owned_by`, model-list fields
   or a `/props` answer (llama.cpp, vLLM, SGLang, Ollama, LM Studio,
   OpenRouter, the vendors' own APIs)
3. `model:<name>`: globs on the normalized id (lower case, path, `:tag`,
   `.gguf`, shards and quantization suffixes removed) or a chat-template
   marker, least specific first
4. `probe`: what the server said this session (served window, trained
   window, output limit, capabilities)
5. `ledger`: what earlier sessions observed (see below)
6. `user:<file>`: `<config dir>/profiles/*.json`, same entry schema
7. `config`: `context_window`, `max_tokens`, `temperature`, `top_p`,
   `effort` (or `MECCHA_EFFORT`, or `--effort` for one run) and a
   free-form `provider.profile` patch

Sampling has one step more, off until it is switched on
(`"provider": {"profile": {"sampling": {"follow_server": true}}}`): what the
server reports for the model (`/props`, `/api/show`, or a `temperature` in the
model list) then goes before layers 1 to 3 and after 6 and 7, value by value.
A greedy report is not used, and Meccha's own values are sent. No report, or
one with a value that cannot be, changes nothing. `doctor --model` shows it.

Sections: `limits`, `reasoning`, `effort`, `sampling`, `request`,
`messages`, `calls`, `cache`, `speed`, `errors`, and two extension
sections other modules own: `tools` (per-model tool profile: `tier` and
any fields the tools layer adds) and `harness` (per-model harness
settings). `ModelProfile::extension(name)` returns either as JSON.

## Window and output

The window is the configured or tabled one, capped by what the server
serves (llama.cpp's per-slot `n_ctx`, vLLM's `max_model_len`, Ollama's
loaded context), else 32,768 (never above the trained length). `0` in the config
means "from the profile". A prompt the server refuses as too long
(overflow regexes per profile, numbers read from `limit`/`used` groups)
lowers the window, compacts and sends again (twice at most). A reply whose
prompt count is far below what was sent (under `truncation_ratio`, 0.7)
means the server cut the prompt: the window is lowered and a once-per-
session notice gives the profile's fix (`-c`, `--max-model-len`,
`OLLAMA_CONTEXT_LENGTH`). Requests the cache may have shrunk are not
judged on servers that never report cached tokens. The output budget is
the profile's `default_output` (≤ `max_output`, ≤ half the window) unless
`--max-tokens` or the config sets one.

## Requests

- **Reasoning** goes back in the field it arrived in (`reasoning_content`,
  `reasoning`, `thinking`; `reasoning_details` as the exact array), for
  the current tool loop, all of history, or until the history is rewritten
  (`reasoning.replay`: `current_loop`, `all`, `until_compaction`). With
  `current_loop` a new prompt takes the last loop's reasoning out of what
  the server has read, so it reads that loop again; the other two avoid it
  where the server's template takes old reasoning back, and
  `until_compaction` is the default for servers nothing is known of
  (measured on a local Qwen: 749 instead of 5,453 tokens to read at the next
  prompt). Signed thinking the
  server points at in a 400 (it can be bound to all that came before it) is
  left out from then on, and later thinking still goes back. Inline
  `<think>` (or Harmony analysis) text is shown as thinking while it
  streams and stored with its exact bytes, so the replay is byte-identical.
- **Sampling**: `set` sends the profile's values (never a possibly greedy
  server default); `server_default` sends only what the user configured.
  `exclusive_temperature_top_p` keeps one of the pair. Floats are written
  as typed (`0.7`, not `0.699999988`).
- **Effort**: one session setting (off/low/medium/high/max) mapped by the
  profile to a merge patch (`reasoning_effort`, `thinking`,
  `chat_template_kwargs.enable_thinking`…). Unmapped levels send nothing.
  `steps` is the effort of a call that follows a tool result, where the
  profile sets it and the person chose none: over 533 recorded calls of a
  local model an eighth of them held 64% of all thinking, and half of those
  ended in an action of a line or two. A step thinks briefly, acts and sees;
  the number of steps has no limit, and a first answer thinks as long as it
  likes.
- **Request fields**: `parallel_tool_calls`, `stream_options.include_usage`,
  `max_completion_tokens`, `extra_body` (llama.cpp `cache_prompt`),
  `drop_fields`, `tool_choice`. A 400/422 naming a field Meccha added on
  its own drops it for the session (the ledger remembers it) and sends
  again at once; images refused are the same mechanism.
- **Messages**: tool-call ids mapped deterministically to the profile's
  format (`portable`, `max40`, `alnum9`); `assistant_after_tool` and
  `merge_user_turns` for strict templates; text tool-call mode puts a
  catalog in the system prompt and replays calls as `<tool_call>` text.

## Tool calls

Arguments are parsed as sent, else repaired (fences, invalid escapes, raw
control characters, trailing commas, single quotes, Python literals,
unquoted keys, missing closers unless cut off, double encoding) and
counted; else the call is not run and the model is told exactly where the
JSON broke (character, line, column, field, excerpt). A name slightly off
(case, `functions.` namespaces, leaked template tokens, the profile's
aliases) runs the tool it plainly means when exactly one matches. Calls
written as text are recovered as before; calls written only inside the
reasoning are recovered when the reply has nothing else. New call ids are
nine letters and digits, valid for every format.

## Tiers

The tier is the one rule for what waits behind ToolSearch; the tool
registry (`src/tools/registry.rs`) is the catalog and the loader. There are
six tiers, largest first: `full` (everything up front, the extension tools
too; only when chosen), `wide` (the extension tools wait, but not those in
`at_hand`: Computer, Record, Watch, Terminal, Mark. Of sixteen agents in a long
session none ever looked up a tool it had only read one line about),
`standard` (all extension tools wait), `compact` (also rarely used named tools and
any tool heavier than 2,000 tokens), `lean` (only the lean core up front:
Read, Write, Edit, Bash, BashOutput, TaskStop, Glob, Grep, WebFetch,
WebSearch, Agent, AgentWait, Tell, TodoWrite, GoalUpdate, AskUserQuestion, Skill,
ToolSearch, plan mode, Wait, Board) and `minimal` (Read, Write, Edit, Bash,
Glob, Grep, TodoWrite, ToolSearch). Every tier sends more than 12 connected
MCP tools through ToolSearch too.

At session start the fixed prefix (system prompt plus the tool list exactly
as the registry builds it) is measured for each tier, and the largest one
whose prefix fits `limits.prefix_budget_pct` (18%) of the window and whose
tools fit `limits.tool_budget_pct` (12%) is used, the smallest when none fits. That folds in two
earlier rules: "no chosen tool set and the standard tools over a tenth of
the window means the lean set", and "below 32K tokens the Browser tool
waits behind ToolSearch" (the Browser is heavy, so the tiers that fit a
small window defer it by size). A tool set chosen in the settings
(`tools.defaultSet`, also per model under `tools.models`) or by the model
table's `tools.tier` names a tier and wins over the window (`all` is
`full`, `small` is `minimal`, `auto` chooses). Above the tier, a profile's
`load`, `defer` and code mode still decide single tools; ToolSearch, Read
and Bash are never deferred, and nothing is deferred for an agent without
ToolSearch.

Smaller tiers also drop prompt sections by heading, cut tool descriptions
to their first sentence, and at `minimal` leave parameter descriptions out
of the schemas (names, types, enums and required fields stay) and list the
deferred tools by name only. The deferred tools are listed once, in
ToolSearch's description, whether loaded or not, so loading one never
changes the cached prefix; a loaded tool joins the list from the next
request. An 8k window gets `minimal`: about 700 tokens of tools whatever
else is registered. A `# Tool calls` note asks for independent calls in one
reply. The tier is chosen once, at session start (test runtimes too), and
`doctor --model` lists the tools it leaves on demand.

## Cache, slots and side calls

On the main lane each request's prefix units (system and tools, then each
message) are hashed; the reuse the server reports is compared with the
shared prefix, and repeated large shortfalls give one quiet notice with
the likely causes. On a llama.cpp server with several slots the main loop
is pinned to slot 0 and summaries on their own prefix to slot 1
(`id_slot`). Compaction summaries go to a configured small model (its own
prefix, side-call effort: thinking off where the profile maps it), or,
with one model, are asked on the main prefix itself (same system prompt,
tools and history, the request appended), so the server re-reads none of
it; after an overflow the summary always gets its own, smaller prefix.

## Ledger and speed

`<config dir>/models/ledger/<server>/<model>.json` accumulates per model:
calls native, as text or from reasoning; repairs by kind; cut-offs, empty
replies, overflows, truncations; refused fields; the learned window;
measured generation and prefill speed (the server's `timings` when sent,
else the clock); prompt tokens per estimate; cache reuse; `doctor --probe`
findings. It is read only at session start, as the `ledger` layer: refused
fields are dropped, mostly-text calls switch to text mode, frequent
cut-offs double the output budget, a probe that saw one call where two
were asked turns parallel calls off, and a slow model (under
`slow_below_tps`) gets the `slow_effort`, at most the `slow_max_tier`
tier, and a smaller inline tool-output share.

## Probe and doctor

At session start (and for `doctor`) the model list is read and, for the
detected server, `/props`, `/api/show`, `/api/ps` (2.5 s each, cached ten
minutes in `<config dir>/models/probe.json`, `MECCHA_MODEL_PROBE=0` turns
it off). No model tokens are spent. `meccha doctor --model` prints the
resolved profile with the source of each setting, the probe, the prefix
against the window and the tier measurements, slots, speed and the ledger;
`--probe` adds three short live requests (two independent calls in one
reply, the reasoning field, quotes/backslashes/newlines in arguments) and
records the findings; `--reset-ledger` forgets the observations. `/status`
has an `adaptivity` row.
