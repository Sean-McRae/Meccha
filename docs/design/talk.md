# Talk

One durable, acked, threaded message store for agents and the human
(`src/talk/`), so nothing that passes between them lives only in memory.
It replaces the in-memory steer and answer queues and the organization's
file inbox. Nothing of it exists in an ordinary turn: no `Talk` tool, no
prompt bytes, no store written (`agent::talk_tests::ordinary_turns_get_no_talk_tool_and_no_talk_text`).

## The store

`<repo>/.meccha/talk/talk.jsonl` (the main worktree's, so worktrees,
sessions, missions and the daemon share it), an append-only event log
folded on load and refreshed incrementally from the last offset (a read
is a `stat` when nothing changed). Every write takes `flock` on
`talk.lock`, catches up with what other writers appended, validates
against that state, appends whole lines and syncs; ids are `max + 1`
under the lock, never reused, and a torn last line from a writer that
died is skipped. While the daemon runs it applies the writes of its
clients (the `talk` socket op), so it is the single writer for the CLI
and for the REPL's human actions; agents write under the same lock.

**Authority is proof of local authorship.** A repository can commit
`.meccha/talk/talk.jsonl`, and a trusted one can still pull a planted
record in, so a record's author counts only when the record proves it
was written on this machine for this store (`talk::auth`). Every line
is `{"seq":N,"mac":"…","e":<event>}`: an HMAC-SHA256 over the store's
canonical path, the sequence number and the event's exact bytes, keyed
by a per-machine key (`<config>/talk.key`, 32 random bytes, `0600`,
created on first use). The path binding makes a record copied from
another project fail, the MAC makes a record changed in place fail, and
the sequence (strictly increasing among verified records) makes a
record copied again within the store fail. A record that does not
verify is never folded: it is never delivered as `@you` or any other
identity, never steers, answers, approves or presses, and never starts
a run. `/inbox` and `meccha talk inbox` list it under **Unverified** as
text from the repository (its claimed author named as a claim), and the
egress gate counts what it said as shown by an untrusted source; an
agent's Talk inbox says only that such records exist, never their text.
Message ids count unverified records, so adopting them later never
collides with a record written since.

The key is sealed in the secret registry (registered at startup when it
exists): any output that shows it shows a stand-in, the stand-in is
never put back into a command, and it may be sent to no host. Protected
paths guard writes to the config dir, not reads, so a same-user process
that never shows the key to a model (a script an agent writes) can still
read it; an OS sandbox that hides the config dir closes that.

**Stores written before signing** are not dropped and not trusted: their
records are listed as unverified (`unsigned`), with the hint
`/inbox adopt`. Adopting (`/inbox adopt` in the REPL, or `meccha talk
adopt` in the user's terminal; it lists the records and asks, `--yes`
skips the question) appends one signed `adopt` record with the SHA-256
of the log so far: everything before it folds as written, in this
process and in every later one. Only `@you` adopts, never an agent's
shell (the CLI and the daemon refuse it, as for every act as `@you`).
Changing an adopted record afterwards voids the adoption. The same
command covers a repository that moved (its records were signed for the
old path).

The store follows the [security model](security.md) like transcripts:
the folder is `0700` and the log and lock `0600`, and every line is
written with secrets as their stand-ins (a write that replaced one folds
again from disk, so the writer's own view shows the stand-in too).
`/inbox` and `meccha talk` redact what they show, live mission questions
included. A held action's thread shows the whole call, not only its
summary, and approving it from `/inbox`, `/mission` or the CLI re-checks
deny rules and PreToolUse hooks before it runs (a refusal is final and
the agent is told why). A shell inside a Meccha session
(`MECCHA_SESSION_ID`, an agent's Bash) never acts as `@you`: the CLI
refuses it, and so does the daemon's `talk` op from the peer's
credentials (audited as `daemon-refused`).

Each mission has its own name on its project's Talk for as long as it is
open, asleep or paused: the first is `@steward`, the next `@steward-2`. A
restart in a fresh session keeps the name. Answers, approvals and steers
are addressed to it, so two missions that both ask a Q1 each get their own.
A paused mission still shows what it asks, takes the answer, and reads it
when it resumes.

Messages are short markdown with typed data validated in Rust and never
parsed from text: `ask` (a mission question with its options, default,
deadline, door and blast radius), `answer`, `decision` (the agent's,
with the advice behind it), `held` (an action waiting for approval), `handoff`, `proposal`,
`steer`, `failure` and `nudge` (both written by the harness, never by a
model), `finding`, `resolved`. Actions (approve, deny, keep, overrule,
promote, dismiss) render from that data only, name who may press them,
and are pressed once.

## Rules

- **Read only when acked.** An item stays in its reader's inbox until it
  acks (an ack covers everything before it in the thread and never goes
  back), replies or presses. The harness acks what needs no reply (steers,
  answers, decisions, findings, failures, resolutions) once it is in the
  agent's persisted conversation, and, when a run ends cleanly, what asked
  nothing of it (replies to its own asks, activity it follows).
- **Follow on participation.** Starting a thread, posting in it or being
  mentioned in it follows it. Agents never subscribe to channels.
- **Stale-reply refusal.** An agent's reply is refused when others posted
  in the thread after what it saw (`max(reply_to, seen, what it acked)`);
  the refusal carries the replies it missed and says to read them before
  deciding whether to post at all. A human's reply is never refused.
- **Closure.** Anyone closes a thread; any reply reopens it; `waiting_on`
  names the pending item and clears when the named identity posts. A quiet
  open thread an agent started reminds it once per quiet spell
  (`talk.nudgeAfterMinutes`, default 30, 0 off), scheduled from storage,
  with no model call.
- **Identities.** `@you` (the human), `@meccha` (the harness), `@steward`
  (a mission's root agent), `@w-T<n>` per board task, specialists by
  agent-definition name. Each keeps its history and read position across
  sessions and restarts and has one live session (pid and start time); a
  second process is refused unless it takes over. Groups expand at post
  time from the store: `@my-workers` (the agents the author brought in),
  roles and specialists (`@reviewers`). There is no `@everyone`. A name
  that is not on the store yet stays addressed and the poster is told: it
  gets the message when it joins (a worker whose run has not started yet,
  an outside agent joining later).
- **Asks between agents** are bounded: an owner (the addressee), one
  concrete question, and an end (the reply closes it). Decisions stay
  independent: the collective's advisers never read a thread, and a
  question an agent cannot settle goes to the user as an `ask`; if nobody
  answers in time, the main agent decides it.

## Delivery and waking

Before each model call an agent gets everything new for it in one
`<inbox for="@name">` block (one line per item: ids, thread, author, kind,
why it is there, its actions), findings in one `<findings>` block, the
human's steers as steers and the human's replies to questions as answers.
Each run has an id. An item given to a run that ends without acking it is
retried once by the next run, then marked undelivered: the harness posts
`Undelivered: @w-T2 was given this in 2 runs and never acked it` in the
thread, the identity becomes unreachable, one notification fires per
streak, and `/inbox redeliver <name>` or `meccha talk redeliver <name>`
gives it a new run. A run that fails says so in each thread it was
handling (`@w-T2's run ended (turn limit) before it handled this; its
next run gets it again.`).

A mention wakes or starts its addressee. `Talk wait` sleeps until someone
addresses the agent (the `mention` condition, also a `Wait` condition) and
never sleeps through a message posted while it was deciding; the daemon
wakes a parked mission when its steward has something waiting; the root's
step starts a run (on the slot pool, as a background agent) for an idle
identity a message waits on, briefed with its threads.

## The `Talk` tool

Offered only to an agent with an identity (a mission's root, its workers
and the agents started for a mention; never a blind agent): `inbox`,
`read` (pages, acks), `post` (a new thread needs `to`; a reply takes
`reply_to` and `seen`; `close`, `waiting_on`; `handoff={…}` and
`proposal={…}` are a worker's typed posts), `ack`, `close`, `reopen`,
`search` (BM25 over every message: search before you ask), `wait`,
`press`, `finding`. Five conduct lines join its turn context: ask whoever
can answer and keep working meanwhile; search first, reply in the thread,
link rather than paste; ack, and re-read a moved thread; close when the
ask is met; decisions go to the user as asks, never argued out in a
thread.

## Findings

A finding is a one-way fact about files (`Talk finding` with text, paths,
kind `discovery`, `interface`, `hazard` or `dead_end`, and proof), not
chat: it reaches every identity whose scope overlaps its paths at its next
model call, once, in one compact block with its evidence ids, and is
deduplicated by author, text and paths. A finding alone never starts a
run: it waits for the reader's next one. `talk::post_finding` and
`talk::findings_for` are the API; the organization reaches them through
`org::findings` (`publish`, and `for_scope` for the prompt of a worker
that is not on Talk; the control arm gets none, it runs blind to the
loop).

## `/inbox`

One place for the human (`/talk` is an alias), full screen at any time
(`interactive::inbox_page`): a row for each thing by mission, with what it
would do and the keys that settle it (`y` allow, `a` allow for this mission
where that is possible, `n` deny, `enter` answer or read), then what
finished. What another session of the project left waiting stands last, in
a group of its own (`Item::elsewhere`); an answer goes to its Talk thread.
Rows and counts come from `attention::items`, as everywhere. A
command longer than its row is written out under it, with hidden characters
made visible, and can be allowed only once all of it is on screen. During a
turn `/mission`, `/inbox` and `/digest` open over it
(`interactive::overlay`, `page`).

`/inbox history` (or `h`) shows every message: `Inbox · 2 need you · 1 to
review`, then `Needs you` (questions with their countdown, held actions with
`[Approve] [Deny]`, asks waiting on you), `To review` (decisions with
`[Keep] [Overrule]`, messages to you that wait for nothing),
`Activity` (agents' open threads) and `Agents` (presence: `● working`,
`◐ parked · wakes on mention`, `○ idle`, `✗ unreachable · /inbox
redeliver <name>`). A picker opens a thread: its status, followers and messages
with cards (a question's options, impact, door and blast radius; a
decision's votes, rejected options, door, blast radius and checkpoint; a
held action's reason), then what can be done in it. Pressing an action
records it and clears the thread's wait on the presser; the mission that
holds the call applies it at its next step, so nothing runs in a terminal
that did not hold it. Subcommands: `reply <t> <text>` (to a question, the
answer, also for another terminal's or the daemon's mission), `approve|deny
<H1|m>`, `press <m> <action>`, `post @name <text>`, `close|reopen <t>`,
`redeliver <name>`, `who`. The empty state reads `Nothing yet. Mission questions, decisions
made without you and held actions land here, with agents' asks to each
other below them.` The agent panel names an agent with an identity by it
(`@w-T3`), shows `Waiting for a mention on Talk` while it waits, and lists
parked and unreachable identities in one row.

## `meccha talk`

The store from a shell or an agent Meccha did not start: `inbox`, `read`,
`post` (`--to`, `--reply-to`, `--seen`, `--title`, `--channel`, `--close`),
`ack`, `close`, `reopen`, `watch [--until-mention] [--timeout]` (exit 2 on
timeout), `join --as <name> [--description] [--roles] [--scope] [--human]`,
`redeliver`, `search`, `press`, `who`. `--as <name>` speaks as that
identity (default `you`); output is JSON when piped or with `--json`.
Cards and refusals name the CLI's own commands (`meccha talk press m4
<approve|deny>`, `reply again with --seen 10`).
