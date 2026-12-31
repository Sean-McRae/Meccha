# Organization and discovery

A big mission can run as an organization: a steward (the root agent) plans
cycles over a shared board, workers with fresh contexts do the tasks, and
Meccha's own checks gate every merge. Nothing of it exists until a charter
asks for it: ordinary turns and ordinary missions get no `Board` tool, no
prompt bytes and no extra calls (`agent::org_tests::ordinary_turns_and_missions_get_no_board_and_no_org_text`).

## When it starts

- Only the person starts one: `/org start [organized|discovery]`,
  `/mission edit mode …`, or `org.autoOrganizeMinutes` (off by default), from
  which length on a mission becomes one by itself. A model may start one
  in GoalUpdate (`charter.mode`) only with the words the person asked for it
  with (`askedFor`), which Meccha looks up in what they wrote; else it is told
  so and works on, with subagents as it likes. The
  notice reads `Running this mission as an organization (organized) · /org to
  see the board`, once.
- The charter also gains `oracles` (check commands that gate merges and a
  `success` verdict) and, for discovery, `metric` (a command whose last number
  is the score) and `metricGoal` (`max` or `min`). Every change is a new
  charter version as before.

## Where it lives

`<repo>/.meccha/org/<id>/`, the main checkout's (worktrees resolve to it
through `git rev-parse --git-common-dir`). The session directory was the
alternative; the project wins because the board outlives sessions and the
daemon's fresh-session restarts, every worktree shares it, and `.meccha/` is
already excluded from git. Inside: `board.jsonl`, `claims/`, `ledger.jsonl`,
`handoffs/`, `journal/cycle-NNNN.md`, `worktrees/`, `brainstorms/`,
`graveyard.jsonl`, `contract.jsonl`, `lessons.jsonl`, `ratings.jsonl`,
`refuted.jsonl`. The track record of models by role is
`<repo>/.meccha/track.jsonl` (shared by every organization and mission of
the project). Conversation (asks, handoffs, proposals) is on
[Talk](talk.md).

## The cycle

1. The steward reads the board, the ledger and the last journal (all in the
   turn context, a few lines; details on demand with `Board view`).
2. It posts tasks (`Board post`: title, detail, deps by id, title or `#n`,
   scope globs, specialist, `writes`, kind `work`, `steward`, `hypothesis`
   or `contract`).
3. `Board run` claims ready tasks and runs them on the slot pool. The first
   run of an organized mission writes the validation contract first (see
   Review). The width is read off the board each round, not chosen: the
   ready tasks that can run together (read-only tasks, and writers whose
   file scopes do not overlap: a writer with no scope overlaps every
   writer), capped by the pool's slots and `org.workersPerPlanner`
   (default 4, 1–8); one slot runs one task at a time. A writer that waits
   is named: `T2 waits: after T1 (shared: src/parser/mod.rs)`. A task of
   kind `contract` commits shared interfaces (types, signatures, stubs)
   before the writers that build on them: writers posted with it whose
   scope overlaps its own get it as a dependency, and it runs first. A
   task of kind `steward` is a sub-steward that owns its subtree and posts
   and runs its own children. Each worker is a Talk identity (`@w-T3`,
   brought in by its planner, with the task's scope) with a task thread
   (`#task:T3`). `Board run` returns early when someone addresses the
   planner on Talk (an ask, a steer, an answer; not the handoffs it
   collects itself): the runs keep going, the planner answers, and the
   next `Board run` collects them. Runs in flight count against the
   planner's span; against the slots only while they hold one, so a run
   waiting on Talk (its slot lent) lets a peer it waits for start, and
   `Board run` looks again when a slot comes free that way. A finished run
   or a new message wakes it at once.
4. Each worker ends with its handoff in its task thread (`Talk post
   handoff={did, concerns, deviations, findings, proof, commits}`), pointing
   to its commits. The handoff file is the full account; the run result is
   one sentence per task, the thread and the file path, read only on
   demand. A worker that forgets gets a handoff written by Meccha from its
   report, marked so.
5. `Board cycle` decides: `success`, `continue` or `pivot`. A `success` re-runs
   the oracles in the main checkout and asks the audit's gap check (the same
   `AuditInputs::gaps` the final audit uses); any gap turns it into `continue`
   and says why. Over budget, or after `/mission tighten`, the verdict becomes
   `wrap-up`.
6. The journal is written from the board and ledger (Meccha's record) with
   the steward's account below it, marked agent-claimed. It carries what
   the cycle measurably changed, from Meccha's records only: `Measured this
   cycle: +0 criteria (2/5 met) · gate oracles 3/5 passed · metric 1.92 →
   1.91 · 3 merges · 1 new dead end · 410k tokens`, and tokens per merge
   with one worker against several (matched-compute accounting). The same
   line is in the cycle's result and the steward's turn context, as
   information: no threshold, no nudge.
6a. The meta-review: when Meccha's records show at least two things that
   went wrong this cycle (review findings it confirmed, merges an oracle
   refused, rebase conflicts, refuted predictions, handoff concerns and
   deviations), one short call without tools names the patterns behind
   them, `LESSON: … | INSTANCES: I1, I3 | PATHS: …`. A lesson must cite two
   instances it was shown; at most three per cycle. A worker's prompt
   carries up to three live lessons on its scope; a lesson not produced
   again for `org.lessonCycles` (default 3) cycles goes dormant.
7. The next cycle starts as a shift: the whole history is summarized and the
   steward continues from ground truth with a fresh context.

## Board

Tasks are events in `board.jsonl` (post, update, requeue) folded on load,
each append synced under a process lock with `O_APPEND`. A claim is
`claims/T<n>.json` made with `create_new`, so exactly one claimant wins across
processes; it holds a lease (`org.leaseSecs`, default 900 s) renewed every
third of it while the worker runs. An expired claim is renamed away and the
task re-queued with its attempts counted. A task is ready when it is open and
every dependency is done.

The steward's turn context also shows the board's shape: `Ready: 5
independent (3 read-only) · 1 waiting on an overlapping writer · chain
depth 4 · slots 2 · first-try pass 72%` (first-try pass is the share of
this organization's tasks whose first merge gate passed).

## Review

**The validation contract.** Before an organized mission's first plan
runs, one blind agent that sees only the charter (goal, criteria, oracles,
non-goals) writes what done means: `ASSERT: <behaviour> | CHECK: \`cmd\``
or `| REVIEW`, with the paths each concerns. Executable assertions whose
command Meccha may run without asking become sealed checks named
`contract A<n>` (hidden, run at the final audit); `contract.jsonl` keeps
the behaviours, never the commands. Workers see the assertions on their
scope; the reviewer gets the review-only ones (`org.contract`, default on).

**The reviewer.** In every writer's merge gate, after the oracles pass and
before the merge, one fresh read-only agent (the consult model when one is
configured, else drawn by track record) gets only the task, the diff and
the contract assertions on the changed files, and reports findings:
`FINDING: … | HUNK: file:line | ASSERTION: A2 | REPRO: \`cmd\``. It never
fixes. A finding blocks only with evidence: it names a changed file and
either its repro fails when Meccha re-runs it in the worktree, or it cites
a contract assertion at a line the diff changed. Blocking findings re-queue
the task in the same worktree (not again within the same `Board run`) with
the findings in the next worker's prompt; the rest are advisory, appended
to the handoff. A repro that held or did not goes into the reviewer
model's track record (`org.review`, default on). Advisory findings are also
posted to the findings board on Talk (`org::findings::publish`), so the
workers whose scopes overlap them get them.

## Track record

`track.jsonl` records, per model and role, outcomes measured against
ground truth: merge gates passed or failed (worker), repros that held
(reviewer), votes the human confirmed or overruled (adviser, auditor),
ideas whose measured result won or lost and judges whose verdict the
measurement matched (generator, judge), distinguishing commands that split
candidates (distinguisher), predictions that survived and refutations that
held (advocate, falsifier). Each (model, role) is a Beta posterior. Where
several models are configured (`missions.collectiveModels`), independent
runs draw theirs by Thompson sampling, never the same one twice in a row.
With one model nothing changes.

## Selection by execution

Every choice among candidates runs things first (`org::readout`): probes
are commands (oracles, sealed checks, criterion checks, the metric, claim
re-checks, distinguishing commands proposed by blind agents), Meccha runs
each in each candidate's working directory, cheap and preferred ones
first, only across candidates nothing has beaten yet, and stops when one
is left unbeaten. Ranking is Pareto dominance over the probes that
discriminated; what stays tied is left to opinion. Probes cost commands,
not tokens. Used by the advice over option worktrees,
investigations (hypotheses ranked by surviving predictions) and the
digest's best lines.

## Ledger

Typed entries (`fact`, `hypothesis`, `rejected`, `decision`, `question`) as
evidence beliefs. Workers propose on Talk (`Talk post proposal={kind, text,
proof}`, a message with `promote` and `dismiss` actions only the steward
can press); only the steward promotes or dismisses (`Talk press`), so the
ledger has one writer. Promotion
resolves the proof against what this agent tree observed (a fact without
observed evidence is refused) and mirrors the entry where Meccha keeps such
things: facts into the mission's facts, questions and hypotheses into the
question register, rejected ideas into dead ends, decisions into the decision
register.

## Specialists and maintenance

A specialist is an agent definition (`.meccha/agents/*.md`) with optional
`scope:` globs and `role:`. Each spawn has a fresh context and its own memory
(`.meccha/agent-memory/<name>.md`, kept in the project even when the worker
runs in a worktree), and its preferred model. A write outside the scope
(the specialist's or the task's) is refused before it happens:
`Refused: README.md is outside alpha-writer's file scope (alpha.txt)…`. Bash
writes are caught at the merge gate, which refuses a branch that changed a
file outside the scope.

Maintenance roles (memory-librarian, deduplicator, test-gardener; read-only,
proposing on Talk) run only in slots that would otherwise sit
idle: never while anything waits in the pool queue, never instead of a ready
task, one per round, each at most once a cycle (`org.maintenance`, default on).

## Writes

A writing task runs in its own git worktree on `meccha/org/<org>/<task>`,
registered with the daemon's janitor. When it finishes, Meccha commits it,
checks its scope, rebases it onto the mission branch (a conflict sends the
task back to its worker with the files named; the worker resolves it in its
own worktree), runs every oracle in the worktree, then merges it
fast-forward. A failed oracle refuses the merge and keeps the worktree for a
retry. Two writers never share a worktree; outside git, writers take turns
in the one checkout.

## Discovery mode

- A line opens with a prediction, a budget, a kill condition, its cheapest
  experiment and a prior (0–1); `niche` tags are the proposer's. A line stays
  unverified until its experiment's evidence is observed. `Board record`
  stores the result and the posterior; the move from prior to posterior is
  the surprise.
- `Board kill` buries the line. The graveyard (all organizations of the
  project) refuses a new line whose MinHash signature over word shingles is
  at least `org.similarity` (default 0.5) similar to a dead one, naming it and
  its reason.
- The archive keeps the best verified line of each niche on the metric.
- The control arm: `org.controlShare` (default 15%) of runs are plain
  resampling attempts at the goal, blind to the lines. Meccha measures both
  arms on the charter's metric; when the loop's best does not beat the
  control's after `org.minArmSamples` runs each, the control's share grows by
  15 points (up to 85%), and falls back as the loop leads again.
- `Board brainstorm`: `org.brainstormSize` (default 3) blind generators (the
  collective's isolation: they see the charter, never the lines, ledger or
  each other); one recombination step aggregates their answers into new
  ideas (`org.recombine`, default on); pooled and de-duplicated, graveyard
  matches dropped. Ideas and every comparison persist in `ratings.jsonl`:
  Swiss-paired judgements (`org.tournamentPairs` judge calls), each pair in
  both presentation orders (a split is a draw, so position bias cancels),
  by a judge whose model is not the generator's; ranked by a weighted
  Bradley–Terry fit with one virtual draw per idea. When two lines testing
  rated ideas both have a score Meccha measured, that comparison is a game
  worth `org.experimentWeight` (default 5) judged ones, and judged games on
  that pair stop counting: experiments override judges, and judges and
  generators earn track records from them. `Board open_line idea=<id>`
  links a line to its idea (matched by similarity when omitted).
- Which line to extend: the steward's context suggests one, sampled with
  weight `sigmoid((score − median)/MAD) × 1/(1 + children)`, so good lines
  with few children are favoured and none is starved; `open_line
  parent=<line>` records the lineage. Work on a line, with two or more
  configured models, uses the model a UCB1 bandit expects to improve the
  line most (reward: the relative improvement Meccha measured).
- `Board investigate`: one blind advocate per competing hypothesis reports
  evidence for and against and up to three predictions Meccha can check
  (`PREDICTION: … | CHECK: \`cmd\` | EXPECT: exit 0` or `| AT: path:line |
  QUOTE: "…"`). Then, once and in one direction only, a fresh falsifier
  per hypothesis sees just the hypothesis and its predictions and answers
  `REFUTE: P<n> | CHECK: …`; there is no reply and no second round. Meccha
  runs every cited check: a prediction survives when its own check holds
  and no refutation's does. Hypotheses are ranked by surviving predictions;
  one whose predictions all failed with a refutation that held goes to the
  dead-end register and `refuted.jsonl` (`org.falsify`, default on).
- `Board aggregate question=…`: for questions no command can settle, three
  drafts written without sight of each other. The steward gets all of them,
  the models behind them when those differ, and what they differ in with what
  could be run or read to show which is so. None is picked: the draft most
  like the others is no better known for it. Saved beside the handoffs.

## Consult

With `"models": {"consult": "<model>"}` in settings.json, naming a model
other than the session's, agents get a `Consult` tool: Meccha sends the
caller's conversation as it stands (its system prompt and messages, the
same prefix its own requests use) plus the question to the consult model,
with no tools, and returns the answer; it runs in the caller's own slot.
Meccha also offers the consult model where it knows a judgement matters:
the collective's auditor, the merge-gate reviewer and the brainstorm
judge. Without the setting there is no tool, no prompt text and no call.

## Throughput

The slot pool is the governor. A planner lends its slot while `Board run`,
`brainstorm` or `investigate` waits, and a worker lends its slot, like any
subagent, while its batch only waits on commands or the network, so slow servers keep 1–2 agents
generating (the swarm's probe sets the capacity) and tool waits never count
against generation.

## `/org`

The organization heading with mode, cycle and id; rows for the board counts,
the ledger, the branch merges go into and the directory; `Cycle` with the
last verdict; `Board` (newest twelve with status glyphs: `✓` done, `●`
running, `○` open, `✗` failed); `Specialists`; and in discovery mode `Lines`,
`Graveyard`, `Archive` and `Control arm`. `/org journal` prints the last
journal; `/org start [mode]` turns the running mission into one. Workers
appear in the agent panel and `/subagents` like any subagent, and the digest
gains the board, cycle, lines and control-arm lines.
