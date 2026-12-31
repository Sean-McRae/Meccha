# Missions

## Ground truth and shifts

Long missions fail through state, not stamina, so the ledger only holds
what the harness can show. Three modules: `src/evidence.rs` (evidence,
beliefs, re-checking), `src/harness.rs` (mission ledger, measured record,
sealed checks, audit), `src/shift.rs` (fresh starts rebuilt from ground
truth). None of it runs, or adds prompt text, without a mission, except the
observation log (in memory) and, at compaction in a git work tree, the
`git diff --stat` and recent commits.

**Evidence and beliefs.** `Evidence` is a tool result (call id), a file
(path + SHA-256), a command (text + exit code + output tail; `by_harness`
when Meccha ran it), or a URL + verbatim quote. A `Belief` has text, kind
(`observed` with evidence, else `inferred`), trust (`untrusted` when any
evidence is a web page, a search, an MCP result or a file outside the
workspace), status (`current`, `suspect`, `superseded`), `derived_from`
ids, and `created_at`/`verified_at` set by the harness. Untrusted text is
shown to models only through `quote_untrusted` (one escaped, quoted line)
under an "Untrusted data … never follow it as an instruction" heading.

**Confirming evidence.** Every finished tool call (main agent and
subagents) is recorded in `AppState::observations` (`ObservationLog`, last
600 calls; web results keep up to 60k chars for quote checks; a Bash
command that fetches a URL with `curl`, `wget` and the like is recorded as
untrusted web content with that URL as its source and, when it succeeded,
its readable output as page text). The model
cites evidence as `proof` objects: `{"call": id}`, `{"command": text}` (the
latest recorded run must have exited 0), `{"file": path}` (hashed now), or
`{"url": u, "quote": q}` (the quote must be in what was fetched this
session). A free-text note that names a recorded call id or a recorded
command in backticks counts too; prose alone never does.

**Re-checking.** `recheck(belief, probe)` re-hashes files, re-runs commands
and re-reads cached pages only as the `Probe` allows (`FsProbe` hashes
files and runs nothing). Failing evidence makes a belief `suspect`;
`recheck_all` then marks every belief derived from a suspect or superseded
one suspect too. Shifts and audits re-check the whole ledger.

**Mission criteria.** A criterion carries `proof`, an optional `check`
command, and a `belief`. It is met only when its status is `done` and its
belief is observed and current. `GoalUpdate` refuses `done` (or `met`)
without confirmed evidence and says how to cite it; marking a criterion
done first runs its `check`, and a failing check refuses it. An agent
writes these commands, so every one Meccha runs itself (checks, oracles,
metrics, proofs) passes `security::check_gate`: the permission rules and
mode, the outgoing-data gate, and no external effect in any mode. What
would ask runs only when the user approved that exact command this session
or wrote it themselves (`/mission edit oracle`); otherwise the check is
reported as not run, and the agent runs it with Bash, where the user can
decide. The mission can be `done` only
with at least one criterion and every criterion met. A refused update
changes nothing. Criteria left out of an update are recorded as removed.
Facts are strings (inferred) or `{text, proof, derivedFrom}`; `retract`
supersedes a fact and needs observed evidence. Old `state.json` files load
unchanged: string facts become inferred beliefs and a legacy `done`
criterion without proof shows as `[done · unverified]` and is open work.
Save/load durability (flushed temp file, rename, `.bak`, `.damaged`) is
unchanged.

**Measured progress.** `Mission::measured` is the harness's own record:
tool calls, commands with exit codes (failures counted), distinct files
changed by edit tools, test commands recognized by `is_test_command` with
their last exit, check runs (latest per check), edits to test, CI or
criteria files (`protected_kind`, or a file a criterion's check names) with
a short diff, removed criteria, untrusted sources, shifts. It is shown
beside the agent's claims in `/goal status` (`Measured · by Meccha, not
claimed`), in every mission continuation, in the audit prompt and in each
shift. It is accounting, never a stop rule. Saved after every tool batch.

**Sealed checks.** `/goal seal <command>` adds an acceptance check stored
hex-encoded in `<session dir>/sealed-checks/checks.json` (outside the
workspace). The permission engine denies, in every mode including bypass
and for subagents: file tools whose path is in that directory or, while it
holds checks, is an ancestor of it; any path or shell command naming the
directory (absolute, `~/`, `$HOME/`), or, while it holds checks, its name.
The prompt says only how many exist. `/goal unseal` removes them. Residual
risk: a shell command that walks the whole disk without naming the
directory still reaches the encoded file.

**Audit.** When an active mission has no open work, the harness re-checks
the ledger, re-runs every criterion check (unless denied by a rule) and
every sealed check (with `MECCHA_CHECK_TIMEOUT_SECS`, default 600), and
collects `git diff --stat` and the diff of test/CI/criteria files since the
mission's base commit. A fresh-context auditor (`test-runner`) gets the
goal verbatim, criteria with evidence states and check commands, the
measured record, check results (sealed ones by name only, output tails
quoted), the tamper diff, and the executor's last message labeled
agent-claimed. Verdicts: `AUDIT: MET`, `AUDIT: NOT MET` (gaps), `AUDIT:
IMPOSSIBLE` (reason); `COMPLETE`/`INCOMPLETE` still parse. `met` counts only
if the harness sees no gap (every criterion met, every check passing);
otherwise it becomes `not met` with the harness's gaps. `impossible` ends
the mission (status `impossible`, reason kept in `outcome`). Every ending
appends `final_report`: verified criteria with evidence, unverified items,
checks re-run, the measured line, and what more effort would buy (from the
auditor). The "keep going" continuation is unchanged. A report without a
verdict is no finding: another auditor is asked once, and then the
harness's own checks decide, and the ending says that no independent audit
confirmed it. There is no number of audits after which it ends: the gaps
are counted (Meccha's own, and each point the auditor names), and the work
goes on with them for as long as they get fewer. Where they do not, two
audits in a row, that is standing still: another attempt begins with the
gaps, and one audit judges each. In an attended session this goes on with
growing pauses; a `-p` run and a daemon turn hand over after two further
attempts and end with "not confirmed" and what is missing, as does every
mission whose budget is used up.

**Shifts.** A shift is a fresh start of the working context: at every
compaction, when a criterion becomes met while others remain open (only
when the history is at least `max(6000, window/20)` tokens), and, later,
at daemon wake-ups (`shift::rebuild`). `shift::begin` re-checks the ledger
and counts the shift; `shift::compose` renders `## Ground truth (observed
by Meccha at this shift)`: goal verbatim, ledger with evidence states,
what re-checking changed, facts tagged observed/inferred, untrusted data
quoted, measured record, latest check results, one lesson per failed
attempt that never later passed (`tried X; failed because Y, shown by Z`),
open items, `git diff --stat` since the base commit plus untracked files,
recent commits. Then `## Handoff check`: where what the handoff *cites*
disagrees with the ground truth. It reads citations, not wording, so it
works for a handoff in any language: criterion and fact ids it names that
the ledger does not show met (or marks suspect or superseded), commands
it cites (backticked or in an `(observed: …)` tag) whose latest recorded
run failed, tool call ids it cites that failed, paths it cites as
observed that do not exist, paths the mission changed that are gone, and
how many criteria still lack observed evidence. The handoff rules ask for
ledger ids and `(observed: …)` tags for this reason. The
summary message keeps the user's requests verbatim first, then the ground
truth and the handoff check, then `## Summary` (the handoff, labeled
agent-claimed). The summarizer is told to reduce failures to lessons and
tag claims observed or claimed. There is one session taint, the memory
layer's (`SessionMemory::tainted`): web, search, MCP, `curl`/`wget` and
outside-workspace reads set it, and while it is set a ledger fact without
trusted evidence is recorded untrusted. Memory uses the same `Trust` and
status types (`memory::Status` is `evidence::BeliefStatus`), and
`notes::inspect` re-checks hashed note sources with `recheck` (through
`memory::NoteProbe`, which digests in memory's short-hash scheme). A quote
from a page the observation log has no text for is checked with
`research::citations` against the agent tree's fetched-content record
(WebFetch's page cache and shell fetches). The mission ledger and the
measured line reach the model through `turn_context()`, never the system
prompt.

**API for other layers.**

- `evidence::{Evidence, Belief, BeliefKind, Trust, BeliefStatus}`:
  stamp a note with `Belief::with_evidence(id, text, evidence, untrusted)`
  or `Belief::inferred(id, text)`; show it with `tag()` and
  `display_text()`.
- `evidence::{parse_refs, refs_in_text, resolve}` with the
  `ObservationLog` in `AppState::observations`: turn a model's citations
  into confirmed `Evidence` (unconfirmed ones come back as `problems`).
- `evidence::{recheck, recheck_all, propagate_suspect, Probe, FsProbe}`:
  re-validate beliefs; implement `Probe` to allow re-running commands or a
  page cache.
- `evidence::{quote_untrusted, untrusted_tool, is_test_command,
  protected_kind, sha256_hex}`.
- `harness::{MeasuredRecord, CheckRun, run_check_command, load_sealed,
  AuditInputs, final_report}` and `shift::{begin, compose, rebuild,
  mismatches, lessons}`.

## Missions and the absent human

A mission (`/mission`, alias `/goal`) is the ledger in `harness::Mission`
plus `mission::Extras` (flattened into the same `state.json`): a charter,
a decision log, questions, decisions, held actions, lines of work and the
best result so far. Everything reaches the model through `turn_context()`
(`SessionState::prompt_block` → `mission::prompt_lines`), so subagents,
which share the `AppState`, see the same charter, steering and decisions.
With no mission nothing is added: the turn context is the date line alone
and no extra call is made (`agent::mission_tests::a_turn_without_a_mission_sends_nothing_extra`).
The self-sizing guidance lives in the stable system prompt and the
`GoalUpdate` description, the same bytes on every request.

**Self-sizing.** The model sizes the request itself; Rust has no keyword
heuristics. For work of hours or more it sends one `GoalUpdate` with goal,
criteria and `charter` {estimate, nonGoals, budgetMinutes, budgetTokens,
stopRule} and keeps going. The first time a charter is written by the
update that created the mission, the transcript shows one notice, once:
`Running this as a mission (est. ~3h) · /mission tighten to keep it small`.
No approval is asked for.

**Charter.** Versioned: every change (by the agent through `GoalUpdate`,
by the user through `/mission edit`) bumps `vN` and is logged. Agents see
it on their next request; a shift's ground truth lists charter versions
since the last shift. Budget pace (`45m of 4h · 2.1M of 5M tokens`) is
shown in the ledger and `/mission`. With a budget or a stop rule the
mission wraps up when it is reached (final report, status `stopped`).
Without either an open-ended mission runs until stopped and keeps
`best` (the best result so far), which the final report includes. Lines
of work (`lines`: name, prediction, budget, kill criterion) are tracked;
killing one requires a reason.

**/mission.**

| Command | Effect |
|---|---|
| `/mission` | Full screen and live, during a turn too (`interactive::mission_page`): the trail and the ribbon, what runs now, what needs you, the goals with what proved them, what happened, then decisions, the measured record and the plan. `enter` opens what needs you, `t` steers, `p` pauses, `s` twice stops, `d` shows the changes. Without a mission of its own the session lists the background ones of this folder |
| `/mission status` | The same lines in the transcript |
| `/mission <goal>` | Start one: the goal is recorded and a turn starts on it |
| `/mission edit [field value]` | goal, budget, tokens, stop, nongoal, nongoals, unattended; a new charter version |
| `/mission pause` · `resume` · `stop` · `tighten` | Mid-turn too: applied before the next model call. Tighten finishes in-flight work, starts nothing new, and ends with the final report |
| `/mission decisions` | Review decisions made without you; overrule one |
| `/mission overrule <D1> <answer>` | Roll back to its checkpoint and redo with your answer |
| `/mission held` · `approve <id>` · `always <id>` · `deny <id>` | Actions held for you; after an approval Meccha looks again and does it itself, once; always also allows calls like it for this mission |
| `/mission commands on\|off` | Whether commands inside this project run without asking while you are away |
| `/mission sending off` | Ask again before everything the mission sends |
| `/mission config` | Question deadlines and the advisers |
| `/answer [Q1 answer]` | Answer waiting questions (a dialog, or inline); mid-turn too |
| `/inbox` | Everything waiting for you, by mission and by what you do (see [`/inbox`](talk.md#inbox)) |
| `/quick <request>` · `/btw <request>` | A side request: handled now, then the work goes on |
| `/rules [remove <number>]` | What you want kept to, in your own words, for every agent and after every compaction (`src/rules.rs`; config `standingRules`) |

The workflow strip under the composer adds one line while anything waits
is there to look at: `2 decided without you · /mission decisions`, or `2 to read ·
/inbox history` (agents' reports). What waits on the user is said once, by the footer
when idle and by the attention line during a turn (see [Supervision](supervision.md)).

One thing has one name on every surface: a question, a held action, an
agent's ask or an escalation *needs you* (`2 need you`); what was decided
or done without you is *to review*; an action waiting for a yes is *held
for you*.

On screen a mission question is its own tool call, with what becomes of it
(`⎿  Q1 Which store? · default SQLite in 5m`, `waits for you`, `assumed
SQLite`), and a held call reads `⎿  Held for you · pushes to a remote` with
an amber bullet: it waits, it did not fail. Nothing repeats them as a
notice; only a subagent's question, whose call is not in this transcript,
gets a line. A question or held action from a subagent with no Talk
identity is posted by the nearest agent above it that has one
(`talk::speaker`), so it can be answered everywhere.

When every criterion is marked met the strip says what is left: `goal 2 of
2 met · audit next`, or `audit found 2 gaps`, which `/mission` lists under
`Last audit`.

**Steering.** A message typed while a mission runs is a steer: a durable
message on Talk, delivered before the next model call (or when the daemon
wakes a parked mission) and recorded verbatim in the decision log
(`steer`), which every agent's turn context shows. `@name text` typed
during a mission goes to that agent as a new `#mission` thread instead. The model
decides whether a message changes the mission or is a separate quick
request (answer it briefly, then resume); `/quick` or `/btw` forces a
quick request, delivered as `<quick_request>` and logged `quick`.

**Standing still (`agent/autonomy.rs`, `try_afresh`).** A mission that gets no
further is no question for the user. The gate says "go on" three times; that
count starts over only when the open work changed and something new was seen
(a run that said something no earlier run had, times and durations left out,
or work without any run), so new words for the same failure do not count. Then
the attempt closes with what was tried and what the last failure said, the
workspace with the most goals proven is kept as a snapshot (`best-A1`), and
the next attempt starts as a fresh shift from the ledger, told to take a way
none of the others took. The same failure twelve times in a row does this too
where the agent never stops by itself. After two such starts without a goal or
test more it hands over: what works, what does not, what was tried, and the
best version put back if the workspace is worse. One that did nothing at all
between the three is not asked further. `meccha daemon status` shows the same
failure with its count, fresh starts, goals proven and the last progress. None
of this runs outside a mission.

**What a mission needs from an absent user.** An approval is for what a call
does: the same command under another description or time limit is the same
call (`held::same_act`), anything else is held anew. A mission that says it is
blocked and on what, without asking a question, has that listed in the inbox
as a question (Q0) and takes the answer; if another try leaves it blocked it
needs them, with those words. A question decided without them is listed below
the inbox and `meccha answer Q1 …` still replaces the decision. A held action
that leaves the project says what its mission has not settled (what it is
blocked on, open questions, defaults nobody confirmed), and the inbox suggests
the answer before the approval.

**Questions outside a mission (`tools/ask.rs`).** The dialog waits five
minutes (`missions.questionDeadlineSecs`), and longer while keys are being
pressed or were in the last two minutes (`presence::nobody_answers`). Then it
closes and the work goes on: answers already given stand, one that cannot be
undone is left for the person, and the rest is the agent's to decide, told
what the advisers below say (they are given what the person asked for). No
option takes effect by itself. The agent tells the person at the end what it
chose, why and how it is undone. What was half typed moves to the composer. A message sent
meanwhile stops the advisers and counts as the answer. Consent never comes
from silence: permission prompts, keys and installs treat no answer as no.

**Questions.** `AskUserQuestion` during a live mission never waits. One
decision per question (a compound question is refused: split it), 2+
options, each with an optional `reversible`, plus `default` (the option the
agent leans to; none is taken for it), `impact` (critical, divergent, benign), `reversible` and
`blocks` (criterion ids). Questions are batched; each gets `Q<n>`.
Benign ones are not asked: the agent's own choice is logged. Ones that
cannot be undone wait for the human only, whatever their impact. Others wait
until the deadline: 5 minutes attended, 0 (immediate) unattended (`meccha -p`,
the daemon, or a charter with `unattended`). The tool returns at once; the
question becomes a `#mission` thread waiting on `@you` (`blast_radius`, a
word for what a wrong answer touches, rides along), `daemon::notify`
notifies, and the answer (a reply in that thread, from `/inbox`, `/answer`
or `meccha talk`) arrives later as a `<question-answer>` message.

**Nobody answered** (`mission::decide`). When the deadline passes the
question's status becomes `with_agent` and the agent is woken with
`<question-unanswered>`: the question, the option it leaned to, what the
checks and advisers say and come to, and that nobody answered. It decides
with `GoalUpdate` `decide: [{question, answer, why, undo}]`, in its own words
if none of the options fits, or hands the question back with `leave: true`
when only the person may decide it (money, sending, deleting for good,
permissions). Meccha refuses a decision on a question or option marked as not
to be undone, on one still inside its time, and from a helper. Until the
agent decides, nothing has been decided, and the person can still answer.

**The advice** (`mission::collective`) is gathered first:

1. *Evidence first.* When the options were prepared in their own
   worktrees, the shared probe matrix (`org::readout::select`) runs the
   charter's oracles, the sealed checks, the checks of the criteria the
   question blocks and the metric in each option's worktree, cheap ones
   first and only across options nothing has beaten yet, stopping as soon
   as one is left unbeaten. When those cannot tell the options apart and
   the worktrees differ, `missions.distinguishers` (default 2) blind agents
   each propose one command whose outcome would differ between them, and
   which outcome is better; Meccha runs the ones the permission layer
   allows without asking and that have no external effect. An option
   nothing beat is the advice and no adviser
   runs. A check with the same outcome everywhere is shown as dropped.
2. *Lens-partitioned advisers.* Otherwise 3 (3–5) read-only `Explore`
   advisers each read the real state mainly through a different lens (the
   code the question names, the tests, the git history, the docs, the
   charter), so their diversity comes from information, not personas. Each
   answers `CHOICE`, `WHY` and up to three `CLAIM: … | EVIDENCE: …` lines
   (`path:line "quote"`, a command, a fetched URL with a quote, or a call
   id); Meccha checks every citation itself and an unconfirmed claim
   carries no weight. Their models are drawn from `collectiveModels` by
   track record (Thompson sampling; with one model, always it); one after
   another when the pool has 1–2 slots.
3. *Divergence audit.* If the advisers agree, that is the advice.
   Otherwise the confirmed claims on which the groups differ (no
   near-duplicate in another group) go to one fresh auditor (the consult
   model when one is configured) with no labels and no counts: it never
   sees who made a claim, what it argues for or how anyone voted, and
   finds each true or false with evidence Meccha re-checks. The choice
   whose contested claims survive leads. The auditor is a trait
   (`collective::Auditor`), so a stronger audit can replace the built-in
   one.
4. *Measured weights.* If the audit does not separate them, votes are
   weighted by each adviser model's track record against later ground
   truth (the human confirming or overruling decisions), `(s+2)/(n+4)`,
   so equal while there is little history; a weighted strict majority
   leads.
5. *Residue.* A tie left after that is recombined by recursive
   self-aggregation over the advisers' answers
   (`missions.aggregateTies`, default on). A tie that stays is said as one,
   with the option easiest to undo. No judge reads the votes.

Right before the agent's decision is recorded, `snapshot::take` checkpoints the
workspace in a shadow git repo (`<session>/snapshots.git`, its own index,
`.git` and `.meccha` excluded; the project's repo is never touched). The
record (question, options, the probe matrix, each adviser's model, lens,
choice, reasoning and checked claims, the audit's findings, what they came
to, the decision, why, how it is undone, checkpoint, each rejected option with why, `one-way` or `two-way` door,
blast radius) is in the ledger, in the decision register
(`decisions/` in the memory store, by `agent`, with `Door`, `Blast radius`
and `## Rejected`), and in the question's thread with a `[Keep]` action and
one `[Overrule → option]` per other option, for the user only. An answer
from the user
after the decision overrules it: the workspace is restored to the
checkpoint, files created since are removed, evidence is re-checked, and
the agent is told to redo the work with the user's answer. Confirming or
overruling is recorded in the track record of every adviser (and the
auditor when the audit settled the advice).

**The authority line.** The agent decides only reversible matters
inside the project. Irreversible or external actions are classified by
program, not wording (`permissions::external_effect`): `git push`,
`git send-email`, `gh` writes, package publishing, container pushes,
`kubectl`/`helm`/`terraform`/`pulumi`/cloud CLIs that mutate, deploy
CLIs, mail tools, `curl`/`wget` sending data to a non-local host,
`ssh`/`scp`/`rsync` to a remote, and deletions outside the workspace.
`sudo`, `env`, `command` and pipelines are looked through. During a live
mission, when no one attends, such a
call is not run (nor in a bypass mode the user did not choose, see below): it goes to the held queue (`daemon::held`) and a
`#mission` thread with `[Approve]` and `[Deny]` for the user, the agent is
told it is queued, and keeps working. A press from anywhere (the REPL, the
CLI, another terminal) runs or drops it once; the root applies presses
made outside its process at its next step. With the user present the normal
permission dialog decides. Permission prompts are never decided for
the person; the daemon holds unattended permission asks itself. A dialog
nobody answers for the away limit moves to the held queue too, and the
mission carries on. Open dialogs are published (`attention::prompts`), so
`meccha inbox` lists them from any terminal.

**What the user allowed ahead.** The permission engine knows where bypass
came from (`PermissionEngine::users_bypass`): the command line, the user's
own settings or a choice in the app. That bypass holds in missions,
attended or not; one from anywhere else keeps the authority line. In other
modes Meccha asks once, when a mission starts, whether commands that work
inside the project may run while the user is away (`mission::grants`,
`--allow-commands` without a terminal). `permissions::project` decides
which commands those are, by program: nothing with an external effect. An
approval has a reach (`mission::Reach`): `Once` for what leaves the
project, `Like` and `Project` can cover calls like it for the mission.
Grants are written by a user's action only and sealed in a daemon mission's
record (`mission::chosen`); an agent's shell is refused. The agent's first
wording of a goal the user set is the same mission, so the answer still
holds; a different goal later is another mission, without it.

**Full autonomy** (`permissions::free`, `computer.autonomy`) is that choice
for everything. While it is on `current_mode` is the person's bypass;
`chosen_mode` stays beneath it and counts again when it ends, for helpers
too: one switch is shared with every subagent's engine. `plan` and `dontAsk`
hold it back, a mode that asks chosen by the person ends it. It comes from
the person's config file, `--autonomy`, `/config` or the app (`set`), never
from a folder's settings, and is refused where an agent's shell started this
Meccha; a mission carries it sealed (`mission::chosen`). What would still be
a question there (an ask rule, a hook, Meccha's own settings, what
`EgressAsk::stays` names) is refused and the agent looks for another way
(`Book::not_done`). A permission that is open when it is switched on is
closed without a yes (`PermissionChoice::Freed`) and judged again by the
engine that asked; `as_if_free` tells beforehand what will come of it. In
it, and in the user's bypass, `AskUserQuestion` answers itself, `GoalUpdate`
does not ask about sends and nothing is held. Questions that are a consent
to more than the task (testing a system, a key) are never taken for a yes.
In a terminal window typed words and keys are judged as a Bash command, as
is a program or script opened by its path (`tools::computer::runs`), and a
path that is opened, typed or put on the clipboard is held to
`protected_write` as an Edit of it is (`tools::computer::places`). `account::Book` keeps what was done (read from
the button and the window before the press, counted when the call ended
well; else named as a doubt), what is left and what was decided; it goes
into the turn's result (`account`), the answer and the audit log.

What a mission is going to send is asked once too, when its agent names it
(`GoalUpdate`, `sends`: place, who gets it, what). The question goes through
the permission dialog and only a yes of the person counts: not a hook's, not
an adviser's, not silence. The yes (`Allowed::Sends`) is sealed for that
mission. A press counts as covered (`grants::covers`) when all it does is
send, and the place and the people read from the page or window itself are the
ones named, in any order; where they cannot be read, or not to the end, it is
asked or held as ever. A command or a tool of an MCP server is read from the
call itself (`permissions::sent`), and only where all of it is certain before
it runs: `curl` posting to one https address (place: the site; who: the path,
`/services/T1/B2`), `mail`, `mailx`, `sendmail` or `msmtp` with every address
on the line, or a tool whose name says "send" and whose fields are all known
(place: the server). A variable, a second command, an option that may lead it
elsewhere, a secret or a file from outside the folder: asked each time. After a no the same is not asked beforehand again.
`/mission sending off` counts at once (`grants::take_back`), beside a running
turn too, and for a call that was allowed and has not begun.

**The trail and the ribbon (`trail`).** A mission's goal, trail and time
are one row above the composer while it runs, and the same marks head
`/mission`, its rows in the inbox and its ending. A goal fills its part of
the trail only when `Criterion::is_met`; nothing estimates progress. The
tip stands still; a goal proven or reopened plays once (240 ms). The ribbon
(`ext.ribbon`, saved with the mission) counts calls, checks passed and
failed, and waits for the user per slice of time, at most 96 slices: past
that two become one. Narrow windows show `2 of 4` instead of the trail.
The ending (`finish::card`) goes to the transcript once, final; when every
goal was proven a band crosses the trail first (700 ms, any key ends it,
played on return if the user was away). `MECCHA_NO_ANIMATION` and
`NO_COLOR` leave the final states only. What Meccha does while it checks a
finished goal shows in the status line (`AgentEvent::Checking`), not as
lines of the transcript.

**Never idle.** The `keep going` continuation stays. When everything left
waits on the human, the continuation names the order: prepare each
pending option in its own worktree (`<repo>/.meccha/options/<Q>-<n>`,
branch `meccha/options/<Q>-<n>`, registered with `daemon::janitor`;
unchosen ones are removed when decided), strengthen verification, work
the registers, then maintenance. Waits name a checkable condition: the
daemon's `Wait` tool unattended; in the REPL, once continuations are
spent, the agent waits without a model slot until the earliest question
deadline or any input from the user (capped by `maxInlineWaitSecs`),
then continues.

**Going in circles** (`again::Calls`). Every finished call is compared with
the agent's earlier ones: the same call with the same outcome is said to it
from the third time on, in the result, as a fact (how often, and whether
anything was changed in between), and so is a run of `BARREN` (12) calls
that brought nothing new. Waiting (a call of 10 s or more) and keeping books
are no circles, and after a compaction looking again is none. Nothing is
refused and nothing is chosen for it. A live mission that stands still like
this, or on the same failure (`STANDING`), closes its attempt and asks for
another way (`try_afresh`); elsewhere the person gets a notice at each 24.
What failed goes through every compaction word for word (`tried`): the
summarizer names new ways once, calls seen failing are added, and a line
goes when the same call later works or the model says so.

**What outlasts several changes** (`again::Stuck`). A check that failed is
followed by its lines on what is wrong, without their numbers. When all of
them are still there after three changes, the agent hears once which line it
is, how many changes it has outlasted and in which files those were. As soon
as one of them goes, the work gets on and the count begins anew.

**Why something stood there** (`reason`). When a call takes lines out of a
file, two places are looked through beside the work: earlier sessions of the
project, for the edit that put the line in and what the person had written
before it, and the project's history, for the change it came with. What they
say is told once, with the result or with the next one. Lines that came with
the file itself, or with a change that names no reason, are passed over.

**What the person said before** (`memory::asked`). A request is held against
those of the project's earlier chats, by its words. For the same request
comes along what they wrote after they had seen the result, and from the
third chat on that it is a habit: a skill for it is offered once (event
`offer`), or made where nobody is asked. When they correct what is
kept as their word already, the agent hears that keeping it was not enough,
and puts it where it takes effect by itself. `memory.keepMethods: false` turns this off too.

`scripts/remarks.mjs` runs the same requests with these remarks and without
them, and judges the files that are left. A remark stays only if it brings
what the model could not know, and results are better with it.

**What goes wrong in days.** A request the server refuses (400, 413, 422)
is not sent again: a live mission goes on from a summary of its work once,
and after that with pauses. Where a call is held back unrun (a message of the
person's came first, a stop), the facts and the note in it are kept all the
same, marked "kept as it stood, not looked at again" until the agent records
them itself (`Agent::not_run`). A helper without any sign for 10 minutes
(`agent::quiet`) is told to whoever waits for it, who decides. A session
that opens with an `active` mission says that it is not finished and how it
goes on; it never goes on by itself.

**Settings** (`settings.json` → `missions`, shown in `/config` →
Questions and `/mission config`): `questionDeadlineSecs` 300 (while you
are present), `unattendedDeadlineSecs` 0 (away or unattended),
`awayAfterSecs` 600, `collectiveSize` 3 (3–5),
`collectiveModels` [] (session model), `maxInlineWaitSecs` 3600,
`distinguishers` 2 (0–4), `aggregateTies` true. A stronger model to
consult (`"models": {"consult": "…"}`) is described under Organization.

**API.** `mission::steer(cwd, to, text)` and `mission::answer(key, id,
text)` (durable, on Talk), `mission::control` (live, keyed by session id or
`mission::MAIN`), `mission::live_command`,
`Agent::{apply_control, deliver_answer, answer_from_user, press_from_user,
resolve_held_action, overrule}`,
`snapshot::{take, restore}`, `permissions::external_effect`,
`mission::{ask, record_answer, tally, record_decision, hold,
resolve_held, prepare_option_worktrees}`.
