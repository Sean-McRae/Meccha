# Long-horizon autonomy: design

Date: 2026-12-23. Status: approved by the owner in conversation (rounds Q1–Q24).
Research behind every choice: `docs/superpowers/research/2026-12-23-next-level-research.md` (12 reports, sources inline).

## Intent

Meccha must handle anything from a one-line question to a project that runs unattended for days, weeks or months: research, engineering, open-ended discovery. It should use itself and its swarm to solve problems and make decisions together instead of waiting on the human, and get the most out of any model, including slow local ones (the owner's main server, "Arcane", does about 18 tok/s shared: extra concurrent agents split the same throughput).

The evidence says long runs fail through **state**, not stamina. False beliefs written into the agent's own notes, drift after finishing and then waiting, claims that diverge from reality, reward hacking on long hard tasks, and silent loss of old knowledge through compaction. No published system stays coherent for weeks in one context. The long successes (Anthropic's 2-week C compiler, Cursor, Kosmos) run short fresh sessions over durable, evidence-backed state.

## Goals

- Simple requests stay ordinary, fast turns. The long-run machinery costs a simple turn nothing (no extra prompt text, calls or checks).
- The agent sizes each job itself and promotes big ones to a mission without asking. The human can always steer, tighten, pause or stop.
- Within a mission: never idle while the goal is unmet. Never block forever on the human. Decide reversible questions collectively when the human is away. Stop when the goal is genuinely done, and say what more effort would buy.
- State that cannot poison itself: every belief is tagged with evidence or marked inferred, and is re-checked.
- Memory that loses nothing and stays small in the prompt.
- A daemon that runs missions for weeks, sleeps on events without holding inference slots, survives crashes, and reports through a digest.
- A persistent organization of specialists and a discovery mode for open problems.

## Non-goals

- No debate for decisions and no open-ended debate (it underperforms independent sampling plus voting at equal cost): decisions stay independent, made from evidence and blind advisers, and no agent judges an exchange. Agents may address asks to each other in threads, each with an owner, one concrete question and an end (the reply closes it); see Talk in `docs/DESIGN.md`. One bounded exception to no debate: when competing hypotheses are investigated, a fresh falsifier may attack each hypothesis's predictions once, in one direction only (no reply, no second round), and the harness decides by re-running the checks both sides cited.
- No vector database or graph-RAG infrastructure (BM25 over files wins at this scale).
- No fine-tuning or LoRA.
- No task-specific rules. No loop detectors or anti-loop nudges. The existing mission "keep going" continuation stays (owner decision).

## Anti-goals (a failure even if it works)

- A simple question turning into a long run, or a quick turn getting slower.
- The agent stopping or "waiting" while the goal is unmet and nothing it waits on can wake it.
- The agent polishing forever after the goal is met (the 11-hour Blender run).
- Collective decisions on anything irreversible or external.
- Any rule that only works for one model, provider, task or terminal.

## Constraints for every builder

- Rust, single binary, existing architecture: `src/agent.rs` loop, `AgentEvent` stream to `src/render.rs`, inline-scrollback UI (`src/input.rs`, `src/viewer`), theme tokens in `src/theme.rs`. `docs/DESIGN.md` is the interface contract; keep it updated. Record verification in `docs/VERIFICATION.md`.
- Universal: model-, provider-, situation- and terminal-agnostic. Root-cause fixes only.
- Tests: unit tests plus `src/mock_server.rs` scripted provider. Interactive checks via tmux (create your own uniquely named session; kill only that session). Do **not** run against the live provider unless the orchestrator says so (one live session at a time on the shared server).
- Never modify `~/.config/meccha/config.json`. Use `MECCHA_CONFIG_DIR`/temp dirs for test config.
- Never `pkill`, `killall` or `tmux kill-server`; kill only processes you started, by PID or exact session name.
- Never print environment variables or secrets into output, logs, or screenshots.
- Commits: author is the repo's configured user; **no Co-Authored-By or any AI attribution lines**.
- Full suite must pass and the release build must be warning-free before you finish.

## Approaches considered

- **Ground truth first (chosen):** speed, then evidence-backed state, shifts and memory, then the daemon, then the organization. Every later layer depends on state that cannot poison itself.
- Daemon first: weeks-long runs sooner, but on notes that rot (the documented top failure).
- Organization first: visible swarm behaviour soonest, but a swarm without ground truth spreads false beliefs 4–17× faster.

## Design

### Phase 0: speed for every turn

1. **Cache-stable prompt.** The system prompt, tool definitions and loaded memory serialize byte-identically between turns (deterministic key order, no timestamps or volatile values in the prefix). Volatile state (date, git status, ledger status, budget) goes after the stable prefix, at the end of the conversation (for example in the latest user message or a trailing system block), never rewriting earlier messages. History is append-only except at compaction. Reasoning blocks replay exactly as received. Add a debug/metrics line for cache-read tokens when the provider reports them.
2. **Observation masking before compaction.** Before summarizing, replace old tool-result bodies (older than the recent tail) with a short stub naming the tool and arguments and saying the result can be re-read. Only summarize if that is not enough.
3. **One-time environment snapshot.** Deterministic probe at session start (cwd, git branch/status summary, detected manifests and test commands, toolchain versions), appended once to the first user turn, not the system prompt.
4. **Truncation footers and actionable errors.** Every cut-off tool output says what was shown and how to get more ("showing lines 1–400 of 2,310; use offset=401"). Tool errors name the fix.

### Layer 1: ground truth

- **Evidence model** (`src/evidence.rs`): `Evidence` is one of: a tool result (call id), a file (path + content hash), a command (text + exit code + short output excerpt), a fetched URL (URL + verbatim quote). A `Belief` has text, kind (`observed` if it has evidence, else `inferred`), trust (`trusted`, or `untrusted` when derived from web pages or third-party content), status (`current`, `suspect`, `superseded`), created and last-verified timestamps (set by the harness, not the model).
- **Re-checking:** `recheck(belief)` re-validates evidence cheaply and deterministically (file hash still matches; command still exits the same; URL quote still present only if cached). Failing beliefs become `suspect`, and beliefs derived from them are marked suspect too.
- **Mission criteria** carry structured evidence and an optional check command. The ledger rejects marking a criterion met without observed evidence. Deleting a memory note or claiming the goal met requires observed evidence.
- **Measured progress:** the harness keeps its own record per mission (criteria evidenced, tests passing count where detectable, distinct files changed, commands run with exit codes, checks re-run). It is shown beside the agent's own claims in status views, the audit, the handoff and the digest. It is accounting, never a stop rule.
- **Sealed checks:** acceptance checks stored in the session directory outside the workspace, which the agent's tools cannot read or edit (enforced in the permission layer for file tools and for shell paths). The harness runs them itself at audit time. Edits to test files, CI config or criteria files during a mission are flagged to the auditor with the diff.
- **Genuinely done (Q7):** every criterion has observed evidence, and an independent fresh-context auditor re-runs the checks (including sealed ones) and agrees. Then the agent stops and reports what was verified, what is unverified, and what more effort would buy. The audit verdict is `met`, `not met` (with the specific gaps) or `impossible` (with the reason).
- **Untrusted content:** memory or ledger entries derived from web or third-party content are tagged untrusted; they can be cited as data and are never presented to the model as instructions.

### Layer 2: shifts

- A shift is a fresh start of the working context. It happens at every compaction, at each mission milestone, and on every daemon wake-up. There is no fixed timer.
- On a shift, the context is rebuilt from ground truth, not narrative: the charter and the user's requests verbatim, the ledger with evidence states, `git diff --stat` and recent commits, the measured-progress record, latest check outputs, open registers. Each failed attempt is reduced to one lesson ("tried X; failed because Y, shown by Z"). Carried-forward text is tagged observed or agent-claimed.
- The previous session's handoff note is read **after** the ground truth, and mismatches between the two are listed before the agent adopts anything from it.

### Layer 3: memory that loses nothing

Layout (project scope under `.meccha/memory/`, global scope under `<config dir>/memory/`):

- `episodes/YYYY-MM/<session>.jsonl`: append-only, harness-written, never deleted. Key tool results, user corrections, pass/fail transitions, decisions, each with an event id and timestamp. Compaction appends to it before summarizing.
- `notes/*.md` (existing topic notes stay where they are and remain valid): frontmatter stamped by the harness on write (`updated`, `sources`, `derived_from`, `trust`, `status`). Notes whose listed sources changed after `updated` are flagged `(stale?)` in the index.
- Registers: `questions.jsonl` (open / under test / supported / refuted / dormant, each with evidence ids), dead ends (what was tried, why it failed, evidence), `decisions/NNNN-title.md` (context, decision, status, superseded-by). Open items are pinned in the index.
- `INDEX.md`: the only always-loaded part, with a hard cap enforced by the harness (line and byte limits; over the cap the write is refused with a message asking to merge or drop entries). Ranking for what makes the index: usage-based activation (read timestamps in `.usage.json`), pinned open items, suspect/conflict items. Falling out of the index never deletes anything.
- **MemorySearch** tool: in-process BM25 over episodes, notes, registers and research cache; returns ranked snippets with ids.
- Edits are small deltas: a rewrite that shrinks a memory file by more than about 40% without explicit deletions is refused.
- Lessons and notes from subagents go to `inbox/` as proposals; the root agent (or consolidation) merges them. Conflicting claims are kept as an explicit `CONFLICT` entry, not resolved by last-write-wins.
- Global memory holds only user preferences and machine facts. Load order: global, then project, then local; project and code always win.
- **Consolidation** runs at compaction (extract up to 3 durable learnings, only from verified outcomes: a user correction or a fail-to-pass transition) and on demand (`/memory consolidate`), skipped when nothing changed.

Research improvements (in the same phase, since the research cache is memory):

- Research is done inline by default, triggered by value of information: an unfamiliar API, crate or version; the same error after one failed fix; the user asking for latest or current information; choosing between libraries. Local sources (repo, lockfile, vendored docs, memory) are checked first. The research subagent is used only for broad questions that split into parallel parts, runs in the background, and never sits queued: if it cannot start, research inline.
- Research results must name the plan step they change, or say "no change".
- WebSearch: a keyless fallback chain of backends with block detection (CAPTCHA, empty, HTTP 202) and per-backend cooldown with jittered backoff; merged, deduplicated results ranked deterministically (cross-backend recurrence, first-party domains such as official docs, registries and project repos boosted, known content farms penalized); optional configured SearXNG or keyed APIs. Registry routing for package questions (crates.io/docs.rs, PyPI JSON, npm, pkg.go.dev) and `llms.txt` probing for docs sites.
- WebFetch: readability-style main-content extraction, large pages returned as an outline plus the BM25-best chunks for the question with offsets for more, GitHub blob→raw rewrites, PDF text, an on-disk cache with conditional GET.
- Citation check: a cited URL must have been fetched this session and the quoted text must appear in the cached page; failing claims are flagged.
- Research cache: `.meccha/research/` keyed by normalized query or URL, with fetch date, TTL and dependency version; looked up before searching.

### Missions, steering and the absent human

- **Self-sizing (Q19):** every request starts as a normal turn. Before big work the agent estimates the job size. If it is hours or more, it promotes the request to a mission itself, writes a charter (goal, acceptance criteria, non-goals, effort budget proportional to the request) and announces it in one line ("Running this as a mission (est. ~3h) · /mission tighten to keep it small"), without waiting for approval. A mission that turns out small just finishes. The human can start one with `/mission <goal>` (the existing `/goal` stays as an alias).
- **Commands (Q17):** `/mission` (charter and status, including measured progress and budget pace), `/mission edit` (versioned; agents pick changes up at the next shift), `pause`, `resume`, `stop`, `tighten` (wrap up what is in flight and finish with a report).
- **Steering (Q15):** messages typed during a mission steer it immediately and are recorded in the decision log so every agent sees them. A separate quick request runs as a quick turn at the front of the queue and the mission resumes after.
- **No slowdown (Q16):** with no active mission, none of this adds prompt text or calls.
- **Questions with deadlines (Q5):** every question to the human has a deadline: about 5 minutes when attended, immediate when unattended (headless, daemon, or a mission marked unattended). Both are configurable in `/config`. While a question is pending, the agent keeps working on anything it doesn't block. Questions are batched, and compound questions are split.
- **Collective decision (Q13):** after the deadline, 3–5 short subagent runs each read the real state and answer independently without seeing each other's answers (different configured models when available; sequential on a slow server). The answers are pooled and a fresh judge decides; on a split, the option easiest to undo wins. Each decision is logged (question, options, each agent's reasoning, decision, rollback checkpoint taken just before acting). On return the human sees the decisions made in their absence and can overrule one, which rolls back to its checkpoint and redoes the work.
- **Authority line (Q2):** the collective decides only reversible, in-project matters. Irreversible or external actions (push, deploy, send messages, spend money, delete outside the project) go to a held-actions queue for the human, and work continues elsewhere. Permission prompts stay with the human or with an enabled safety classifier, never with the collective.
- **Never idle (owner rule):** within a mission, "stop" or "wait" is never a valid outcome while the goal is unmet. A wait must name a condition the harness can check (a process, a file, a time, a provider coming back) and the agent works on something else meanwhile. When everything left is blocked on the human (Q8), work in this order: prepare every option of each pending decision in its own git worktree so the answer applies instantly; strengthen verification; work the open-questions and dead-end registers; maintenance.
- **Open-ended goals (Q9):** the charter states a budget or stop rule; without one, the mission runs until the human stops it, always keeping the best result so far and reporting in the digest. Individual lines of work are dropped by their own kill criteria; the goal is not.

### Layer 4: the daemon

- `meccha daemon` (start/stop/status) is a separate background process that runs missions without a terminal and survives the terminal closing. It does not depend on systemd. Opening `meccha` attaches to it: running missions and agents appear in the existing agent views and can be watched and steered.
- **Journal:** an intent record before each tool call and an outcome record after it, flushed. On restart an intent with no outcome is classified: read-only tools re-run; shell commands and edits are reported to the agent as "interrupted, effects unknown, verify state"; detached jobs are reattached by PID and start time.
- **Wake-ups:** a table of conditions (time/cron, file change, process exit, CI status poll, a local inbox file, provider back up). An agent waiting on a wake-up releases its swarm slot and is dropped from memory; on wake it is rebuilt from the journal and ground truth plus a short delta of what changed while it slept (git HEAD, files, exited jobs, elapsed time, model change). Each wake-up is a shift.
- **Long jobs** (training, renders, simulations) are managed objects: launched detached, logged to a file, PID recorded, and their exit becomes a wake-up. No tokens are spent while they run.
- **Supervisor:** a crashed agent restarts from its journal; if it crashes twice, it restarts from its brief alone; on the third crash within the window it escalates to its parent as a tool result. The daemon restarts itself under a small watchdog.
- **Provider circuit breaker:** repeated failures open the circuit; agents park waiting on "provider up" instead of burning retries; model swaps happen only at a shift; every turn records the model used.
- **Budgets:** per agent, per mission and per day, in wall-clock time and tokens (dollars for hosted APIs), shown as pace ("38% of this week used, day 2 of 7"). Over budget means park until the window resets, then escalate; never kill.
- **Janitor:** nightly: prune orphaned worktrees, reap zombie processes Meccha started, rotate logs, warn on disk use.
- **Digest and notifications (Q18):** a daily digest written when something changed, shown when `meccha` opens, built from the ledger and measured record (not the agent's prose): done, blocked, spent, decisions made in absence, held actions, claimed vs observed, crashes and restarts, model swaps. Questions and held actions notify immediately: terminal bell, optional desktop notification (including Windows from WSL), optional hook command.
- **Defaults (Q3):** tuned for a slow shared local server (one or two agents generating at once, budgets in hours). Hosted providers get wider fan-out and dollar budgets automatically.

### Layer 5: the organization

- **Charter:** a versioned file per mission (goal, non-goals, oracles/check commands, budget).
- **Steward cycles:** the root agent reads the board, ledger and last journal; plans and posts tasks; the slot pool runs them; it collects handoffs; it decides success / continue / pivot; writes a cycle journal entry; then starts the next cycle fresh. Sub-stewards may own subtrees. Keep roughly 3–5 workers per planner.
- **Board:** `board.jsonl` that outlives sessions: tasks with dependencies, claims made by atomic file creation with expiring leases, re-queued on expiry.
- **Ledger:** typed entries (fact, hypothesis, rejected, decision, question) with evidence pointers; children propose, the steward or a verifier promotes. Single writer.
- **Specialists:** named agent definitions with their own memory directory, file scope and preferred model; fresh context each spawn, same memory. Maintenance roles (memory librarian, deduplicator, test gardener) run only when slots would otherwise be idle.
- **Handoffs:** a child's result is a handoff file (did, concerns, deviations, findings) plus a short summary; the parent reads the file only as needed.
- **Discovery mode (Q23):** each line opens with a written prediction, a budget and a kill condition. Dead lines go to a graveyard that blocks near-duplicate re-proposals (shingle/MinHash similarity, no embeddings needed). Every idea is unverified until its cheapest experiment has run. Pre- and post-experiment beliefs are recorded (surprise as a signal). An archive keeps per-niche elites. About 15% of budget goes to a plain resampling control arm, and budget shifts to it automatically if the elaborate loop is not beating it. Brainstorming is independent generation (blind to each other), pooled, ranked, then tested as competing hypotheses.
- Writes stay single-threaded per worktree; one worktree per writing child; CI or checks gate merges.

## Validation (Q24)

- Each phase ships with unit tests, mock-server integration tests and a tmux check of any UI it adds.
- The orchestrator runs one short live trial per phase on the shared server, one session at a time.
- Final proof: an unattended 24–72 hour mission on a measurable open problem (for example speeding up a real program), with nobody answering its questions; judged on the measured record, not the agent's claims.

## Delivery

Build in waves of parallel worktree agents. Wave A: Phase 0; Layers 1+2; Layer 3 memory; research. Wave B (after A is merged): missions and the absent human; the daemon. Wave C: the organization and discovery mode. Each wave is merged to `ux-overhaul` and verified. After all waves, merge to `main` and release.

## Left to the builders

Exact file names inside new modules, data formats beyond what is stated, thresholds not given above (choose sensible defaults, make them configurable, and say what you chose), and the UI wording, within `docs/DESIGN.md` conventions.
