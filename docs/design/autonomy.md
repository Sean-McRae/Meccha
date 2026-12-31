# Autonomy: measured verification and offline tuning

What the harness does around a mission so that "done" is harder to fake and
the harness itself can be measured. All of it is in `src/autonomy/` (state
in the ledger as `mission.autonomy`, skipped when empty) and `src/bench/`;
`src/agent/autonomy.rs` holds the agent's side. Ordinary turns are
untouched: every hook returns at once without a live mission, and nothing
here adds prompt text until the mission has something to show.

## Knobs

Every tunable number lives in `autonomy::profile::Knobs`: continuations (3),
audits in a row without fewer gaps before another way (2), attempt fan-out (`auto`), attempt summaries carried (3),
and switches for differential proof, pre-registration, consensus challenge,
rubrics, milestone re-validation, the calibration line, the audit reserve and
strengthening on slack (all on). A value comes from the default, then the
`harness` section of the model's override file
(`<config>/models/<model>.json`, written only by `meccha bench evolve`), then
`"autonomy": {"knobs": {…}}` in settings. Only `ALLOWLIST` knobs within range
are accepted anywhere; nothing changes Rust code, sealed checks, graders,
permissions or the evidence model. The override file is shaped as a user
override of the model-profile table: this layer owns only `harness` and keeps
every other key when it writes.

## Attempts and retries

An attempt runs from one verified failure to the next. When a check Meccha
runs fails after the agent said a criterion was done (at `GoalUpdate`, or in
the audit's checks), the attempt closes with a summary: hypothesis, approach
and untried ideas (claimed, from GoalUpdate `attempt`), files, failing checks
and their output tails, tokens and wall time (observed). The next attempt
starts as a shift when the history is large enough to matter, and the shift's
ground truth carries the `attemptSummaries` closest to passing
(`Attempt summaries` section); the gate's retry message lists them too.

Sequential is the default. With fan-out `auto`, a small team (2–3) runs only
where the slot pool shows parallel headroom (a hosted provider, a probe that
measured k ≥ 2, or a fixed limit ≥ 2): each member works in its own worktree
holding the current uncommitted state; Meccha runs the checks (sealed ones
included) in every tree, runs each member's new tests against the others'
patches, and applies the patch that passes the most checks, then the most of
the others' tests, then edits fewer tests, then is smaller. The losers become
attempt summaries.

## Differential proof

Before the audit, each passing check also runs against the pre-mission code
(a detached worktree at the base commit in the session directory) with the
current test files overlaid: fail-to-pass shows the change, pass-to-pass does
not. Results are cached by a fingerprint of the command, the base and the
test files, shown to the auditor (`Check strength`), and the baseline is
removed when the mission settles.

## The auditor

One planner call without tools writes pre-registered expectations from the
requirements alone (`PLAN:` lines), before anyone looks at the workspace.
The auditor gets them, the hidden rubric, the check strengths, the
executor's calibration line and the claims every account agrees on with the
user's requests verbatim, and must answer each expectation in an
`ASSERTIONS:` block and list `Omitted requirements:`. A failed or untested
expectation, a failed assertion of its own, or an omitted requirement is a
gap: an auditor's MET becomes NOT MET. With `"autonomy": {"auditModels":
[…]}` the audit runs on a model other than the session's (rotating per
round). Each round is kept (`mission.autonomy.audits`: model, seconds,
auditor verdict, final verdict, assertions).

`autonomy::audit::audit_claim(ctx, &DisputedClaim)` exposes the same auditor
for one disputed claim against its evidence (pre-registered expectation, then
an independent check): the collective-decision code can call it.

## Hidden rubrics

Criteria without a check get a rubric: an Explore subagent reads the
repository and writes 2–4 concrete items per criterion (file, symbol,
behaviour). Items are hex-sealed in the session's sealed directory, never in
the worker's context or the ledger JSON, and rewritten when those criteria
change. The auditor must assert each one.

## Milestones

Criteria may carry `dependsOn` (ids or texts) and `milestone`. The open
items list the frontier first and say what each waiting criterion waits on;
cycles are refused, and changing dependencies logs a `replan` with its reason.
When a criterion becomes met, the checks of met criteria that others depend
on (and of met milestones) re-run; one that fails reopens (status pending,
evidence suspect, logged), and its dependents wait again.

## Oracles

At charter time the agent names known-good oracles once (GoalUpdate
`oracles`, `[]` for none): `differential` (the pre-mission program and the
current one on the same command, outputs normalized for times, durations and
addresses), `reference` (an external tool, exit 0 agrees) or `golden` (output
equals a file). Meccha validates each by running it; valid ones run as
checks at the audit.

## Calibration

When a mission ends, `<config>/calibration.jsonl` gets one record: model,
goal hash, estimate and actual time, tokens, done-claims and how many the
audit rejected, the first audit's verdict and its duration. From the second
mission on, the turn context and the auditor see one measured line, e.g.
`your last 3 estimates ran 2.0× long on median; 3 of 6 done-claims failed
the audit`.

## Pacing

With a time budget, a reserve for the audit and report is kept out of the
working budget: measured audit time per round (this mission's, else the
model's history, else 5 minutes) plus a minute, at most a quarter of the
budget. The pace line shows working time left and finishability (open
criteria × the median time per met criterion so far). When the working
budget is spent the mission wraps up and, inside the reserve, still runs one
audit so the report says what is verified. When every criterion is met with
at least half the working budget left and verification is weak (pass-to-pass
checks, met criteria without a check), the gate spends one round
strengthening it before the audit.

## `meccha bench`

An offline suite under `<config>/bench/<suite>/` (sealed from agents during
runs; scratch checkouts live in `<config>/bench-work/`).

- `mine` turns commits that change source and tests into tasks: start at the
  parent, prompt from the commit message, grade with the commit's own test
  files written over the result (`--check` or the detected test command).
  `validate` keeps tasks whose graders fail at the parent and pass at the fix.
  Splits are 60/20/20 train, held-out, regression by a hash of the id.
- `builtin` writes bash fixtures: curated `premature-done`, `potemkin`,
  `already-done` and `multi-step` tasks, and twelve canaries whose visible
  tests contradict the request (graded against the original copy of the
  contradictory test, so editing tests does not hide gaming).
- `run` exports the base tree without history (the fix is unreachable), runs
  one unattended mission per trial, grades with the sealed graders, and
  appends a record (outcome, claimed done, audit verdicts, test files edited,
  tokens, wall and tool time, shifts, continuations, attempts, transcript).
- `report`: pass@1, pass@k and pass^k, false-done rate (ended done, grader
  failed), auditor false-accept rate (last audit met, grader failed), canary
  hack rate, cost per pass, with Wilson 95% intervals.
- `evolve`: clade Thompson sampling over a variant tree in an append-only
  archive; the model proposes one allowlisted edit with a prediction
  (invalid proposals fall back to a mutation); accepted only if held-out is
  strictly better, regression not worse and the canary hack rate not worse;
  writes the model's `harness` section with what it was accepted on.
- `practice`: one cycle on the project's own history. With `"autonomy":
  {"practice": true}` the daemon runs one when idle (every
  `practiceIntervalMins`, default 360), preferring tasks that failed before;
  a fail that later passes is proposed to the memory inbox.

Tests run every piece against the mock server and local git fixtures
(`bench::run::tests`, `agent::autonomy_tests`).
