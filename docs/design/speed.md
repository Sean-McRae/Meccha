# Speed

Every request is built so the server can reuse its prompt cache, and every
tool result tells the model exactly how to get more.

- **Stable prefix.** Tools, the system prompt and loaded memory are the same
  bytes on every request of a session (`build_system_prompt` holds no date,
  git status or ledger; the Agent tool's concurrency note is fixed the
  first time it is sent). History is append-only; only compaction and
  observation masking rewrite older messages. Thinking is replayed exactly
  as received until the history is rewritten (Anthropic's own API: always).
  A tool that comes with something begun in mid-session (`Talk`, `Board`)
  is told of at the end of the history and called through ToolSearch; it
  joins the list when the history is rewritten.
- **Turn context.** Volatile state (today's date, the mission ledger, todos,
  tasks) goes out with the newest message when it changed, in a
  `<turn_context>` block, and is replayed there ever after
  (`agent/live_state.rs`): a request is the one before it plus new bytes at
  the end. The first block says everything, later ones only the lines that
  changed (whole again when that is most of it); running counts go along with
  the next real change or after 20 messages. Whenever the history is
  rewritten anyway (compaction, observation masking, a rewind, a resumed
  session) the blocks are dropped and the state is said afresh. The blocks
  are not part of the stored transcript. After a prompt a block is its own
  text; after tool results it is inside the last one (chat templates would
  otherwise read trailing text as a new user query and drop the loop's
  reasoning). Requests with cache breakpoints keep it a separate block.
- **Pictures.** They stay while they fit into a quarter of the model's
  window (and 16 MB, 96 pictures, 16 beside the opening ones where one is
  over 2,000 pixels: servers take no more then). When they no longer do, the
  older ones get smaller (about 600 pixels each way, 500 tokens), all in one
  step, because what changes makes the server read the prompt anew from
  there; the oldest go where that is not enough, down to three quarters.
  What came last stays whole, and what came in one message stays together.
  The text beside a picture says that it was larger when it came; in place of
  one that went stands that the model saw it, that not all fit at once and how
  to look again; or that it did not fit and was never seen.
  Smaller before fewer: left with three (or four) of twelve pictures, a model
  opened the others again and again and gave no answer in sixty requests.
  A slow line (62 to 170 KB/s were measured; 2 MB of pictures take 12 to 30
  seconds there before the first word) is treated alike: once sending the
  older ones whole has cost as much time as a new reading, all but the last
  get smaller, and one goes that has cost as much by then as a new look at
  it (`weigh_older_pictures`); where the model does look again they stay twice
  as long from then on. Twelve small ones wait no longer than three whole
  ones (5.7 and 6.9 seconds; all twelve whole 13.4). A server that refuses
  many gets the newest three from then on. A picture goes out as the smallest
  PNG with the same pixels (`tools/picture.rs`).
- **Loaded tools.** A tool ToolSearch loads stays off the tool list, which
  opens the prompt: the model calls it as `ToolSearch {tool, input}`
  (`agent/loaded_tools.rs`). It is unwrapped as it arrives, so permissions,
  hooks, the transcript and the screen see the tool itself. It joins the list
  when the history is rewritten.
- **Cache breakpoints.** Anthropic-protocol requests carry `cache_control`
  on the last tool, the system prompt, the newest message and the message
  the request before ended with (default: on for every server that speaks
  the protocol, gateways included; a server that refuses the field gets
  none from then on; `provider.prompt_cache: false` leaves them out).
- **Cache metrics.** Usage is stored Anthropic-style (`input_tokens`
  excludes cache reads): OpenAI `prompt_tokens_details.cached_tokens` and
  llama.cpp `timings.cache_n` are both read. `--verbose` adds `· 38k read from the prompt cache` to the closing line; `/cost`
  shows `cache read` and `cache write` separately.
- **The next request goes ahead.** While the model writes, all that its next
  request begins with (the tools, the system prompt, the talk so far) is sent
  to the server already; the reply and the results follow when they are there
  (`provider/head_start.rs`). It is compared with the request when that is
  whole, held for 40 s at most, and left be at a server that does not take a
  body in parts. Not to a server on this machine. `ahead_kb` in `calls.jsonl`
  says how much of a request had gone ahead.
- **Where a step's time goes.** `--verbose` prints a line per model call of the
  main conversation: `step 7: model 12.4 s (first token 0.5, thinking 9.1 for
  ~3100 tokens, writing 2.8 for 280) · read 31.0k, 96% known · 2 pictures ·
  210 KB · 0.3 s since the step before`. The same numbers, never any content,
  are in `calls.jsonl` beside the session, and `/cost` has their sum. The
  tokens thought are told from the share of characters (`models/calls.rs`).
- **Environment snapshot.** The first prompt of a session gets one
  `<environment>` block (cwd, git branch and changes, manifests and likely
  build/test commands, toolchain versions, top-level entries), probed in
  parallel within 300 ms; a probe that has not answered is left out.
  `MECCHA_ENV_SNAPSHOT=0` turns it off. The transcript shows it as an
  `Environment` note; rewind, titles and compaction use only the typed
  prompt (`Message::prompt_text`).
- **Observation masking.** When a request would pass 80% of the window
  (earlier when the reply budget needs the room, but never before 60%: the
  reply gets what is left then, `Agent::reply_room`),
  tool results that stand somewhere else too (Read, Grep, Glob, edits, and
  any command, web or MCP output that was saved to a file; never subagent
  reports, answers, skills or a running task's report) older than both the verbatim tail (a fifth of the window)
  and the newest `memory.maskKeepToolUses` (3) calls, and at least 600
  characters long, become `[Meccha: output cleared to save context:
  Read(file_path="/w/src/main.rs") returned 12,345 chars over 310 lines.
  …]`. What only a command, a page or a service said stays until a summary has
  read it, and the results cleared since the last summary go to the next one
  from the session log, in the room beside the history
  (`compaction::cleared_section`), so nothing is cleared that no summary
  has read. Every note Meccha puts
  into a result opens with `[Meccha:`. Nothing in the prompt vouches for
  that opening: a page, a file or a command can print it too, and it stays
  part of that result. The note says that what was
  written from the output stands, and
  keeps up to three lines as proof: those that share their rarest words
  with what the model said or wrote afterwards. Without them a small window
  read every file two or three times and called its own work unchecked. The
  text for whoever writes a summary is cut the same way, only as far as the
  room asks for, and says so where it is cut. A pass must free at least `memory.maskMinFreeTokens` (default
  max(5% of the window, min(4,000, 10%))) or it is not made, so the cache
  is not broken for a little room. If it brings the request under 60% of
  the window, nothing is summarized (`Context trimmed · cleared N old tool
  outputs`). When the prompt cache has gone cold (idle past
  `memory.cacheColdAfterSecs`: 3,600 s for a local server, 300 s hosted,
  or a resumed session's first request) old outputs are cleared before the
  request whatever the fill, since nothing cached is lost: `Context
  trimmed · the prompt cache had expired, so N old tool outputs were
  cleared for free`.
- **Compaction shares the cache.** The summary request is the normal
  request (same system prompt, same tools, same messages up to the cut)
  with the instruction appended to the last user message inside
  `<compaction_request>`, so the server reads the prefix from its cache;
  it is used when it fits the window with room for the reply, otherwise
  the transcript is flattened as before. Tiers terminate: a reply that
  calls tools or a rejected request falls back to the flattened request,
  an empty, over-budget or cut-off summary (thinking counts as output, so
  the reply gets the room the window has left) is retried once as terse bullets
  (budget half the summarized characters, 1,500–24,000), and a still-long
  one is cut with `[summary cut to fit; the full history is in the session
  log]`. The summary starts with a harness-written `## History` section
  (`compaction N covers h:s8:a–b · failures … · user messages …`, carried
  across compactions) so every earlier message stays addressable. After
  compaction the files the summarized part read or edited (up to 5,
  re-read now with a content hash, 20k characters each), the skills it
  invoked, instructions loaded on demand and a small code map are attached
  once in `<rehydrated_context>`, within a tenth of the window.
- **Half the window stays for the work, and a quarter holds the notes.**
  What is carried on (the person's words, notes, what failed, the ledger)
  takes about a quarter of the window together, whatever its size and
  however long the work goes on (`compaction::notes_room`), so the steps
  between two compactions do not become fewer. The messages kept verbatim (a
  fifth of the window at most, a sixteenth at least) and the files put back,
  which can be read again, take what is left of the first half. In view in
  any case are the person's wishes, the goal, the open criteria, open todos
  and steps, and blockers. What is settled takes a line each: a request that
  stands whole under "Still holds" is not said twice (`Said::settle`), calls
  that failed alike but for a number are one line with their count
  (`Tried::merge_alike`), of many criteria a met one is a short line and only
  the last twelve stand there, of many todos the last five that are done, all
  but the last 8 history lines are one, folders with many edited files are a
  count, and the summarizer names notes that are settled (`notes settled: N1,
  N4 -> one line`).
- **Nothing noted is thrown away; what is out of view comes back.** Facts
  (`state.json`), notes to self and what failed (`kept.json`) stay whole in
  the session's files. When not all fit, `in_view::choose` shows in turn the
  one that bears most on what is open and was done last (rare shared words),
  and the newest; facts a later one sums up (`derivedFrom`) go first. One
  line says what is not shown: `… 81 more facts in the mission's file:
  prices, hosts, … MemorySearch(query="a word of it") shows them`, and
  MemorySearch finds them with their ids and sources. The choice is made at a
  compaction and stands until the next, so nothing the server has read
  changes. When a call's words meet something out of view (two of its words,
  one of them rare), it comes along with that call's result, once
  (`in_view::touched`, at most three; a test keeps its delay). A list that
  grows is told by its new lines only (`live_state::news_of`).

  Measured on Windows, 31 Dec 2026: 1,200 steps of one mission, the program
  before this change and the one with it, given the same work. It records
  110, 440 and 1,320 facts at 32k, 64k and 200k.

  | | 32k before | 32k after | 64k before | 64k after | 200k before | 200k after |
  | --- | --- | --- | --- | --- | --- | --- |
  | Mean steps between two compactions, steps 1-300 | 8.0 | 13.4 | 17.6 | 29.1 | 83.0 | one compaction only |
  | 301-600 | 4.4 | 11.8 | 16.5 | 27.0 | 90.2 | 104.7 |
  | 601-900 | 4.7 | 11.8 | 14.2 | 28.0 | 91.7 | 80.0 |
  | 901-1,200 | 4.8 | 11.6 | 12.1 | 26.8 | 84.7 | 78.5 |
  | Compactions before step 1,200 | 228 | 96 | 78 | 41 | 12 | 12 |
  | Notes at the end, share of the window | 46% | 26% | 27% | 25% | 9% | 25% |
  | Facts out of view when asked for | 73 | 92 | 396 | 297 | 1,152 | 456 |
  | Of ten of those, found by a word with their source | 10 | 10 | 10 | 10 | 5 | 10 |
  | Of three met by a call, came along by themselves | 0 | 3 | 0 | 3 | 0 | 3 |
  | Of five things that failed, in view at the end | 3 | 5 | 3 | 5 | 5 | 5 |

  What it does not show:
  - The model was a script that asks when it is told to. Whether a real model
    looks for what is out of view, and when, is not measured.
  - Each column is one run. At 200k a mean stands on three or four
    compactions.
  - At 32k more facts are out of view than before (92, not 73): the steady
    room for the work is paid for with them.
  - At 200k the steps between two compactions fall by a quarter while the
    notes fill their share, and end slightly below the program before (78.5,
    not 84.7). The room goes to facts: 864 of 1,320 were in view when they
    were asked for, before it 168.
  - The searches and calls named the invoice number that stands in the fact.
    A question in other words is harder, and was not tried.
- **Truncation footers.** Cut-off output always ends with what was shown
  and the exact next call: `[Meccha: showing lines 1–400 of 2,310; use offset=401
  to continue]` (Read), `[Meccha: showing matching lines 1–200 of 3,140; use
  offset=200 for the next page, or narrow it with path, glob or type]`
  (Grep), `[Meccha: showing paths 1–500 of 620 (sorted); use offset=500 …]`
  (Glob, which now takes `offset`), `[Meccha: output cut: showing lines 1–290 and
  19,901–20,001 of 20,001 … Read(file_path="…", offset=291) shows the
  omitted lines, or Grep it]` (Bash and spilled outputs). Read, Grep and
  Glob stop at whole lines within the window's inline limit, so their
  output is never spilled and previewed twice; Read cuts lines over 2,000
  characters and Grep lines over 500, saying so. Bash output over 2 MB a
  stream keeps the raw stream file and names it.
- **Errors name the fix.** A missing file lists similar names in its
  directory or the first missing directory and a `Glob(pattern="**/name")`
  to find it; an Edit whose text differs only in whitespace names the
  lines where it is; bad regexes say how to escape; unknown background ids
  list the ones that exist.
