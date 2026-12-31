# Supervision: attention, notifications, coming back

Long-running work (missions, background agents, daemon missions) reaches
the human through one model and a few quiet surfaces. Nothing here
changes a quick ordinary turn: with no long-running work there are no
rows, alerts, title changes, prompt text or model calls. Everything is
built from harness records; no surface makes a model call.

## Attention model (`src/attention.rs`)

- One list of `Item`s, oldest first within a state: `needs you` (a
  question, a held action, a permission dialog waiting, an escalation, a
  budget stop), `asleep`, `ready for review` (a finished mission with
  changes nobody opened), `working`, `done`. Sources: this session's
  mission ledger, the permission dialog while it waits, and attached
  daemon missions (the daemon sends its items with every records
  broadcast; `{"op":"attention"}` answers on demand).
- Every surface reads it: the agent panel, the composer footer, the
  attention line, the window title, notifications, the catch-up, the
  digest, `meccha inbox`. `attention::AttentionSource` / `InboxEntry` is
  the adapter the `/inbox` store consumes; when `/inbox` exists the
  attention line ends with `· /inbox`.
- Talk (`/inbox`): open threads waiting on you are items too
  (`attention::talk_items`). A mission question or held action that Talk
  mirrors is listed once, from the ledger or the daemon
  (`attention::not_listed` matches the Q / h id); anything else (an
  agent's ask, a proposal) is a `Talk` item that `ctrl+g` opens as
  `/inbox t7`. Its text carries secret stand-ins, as `/inbox` shows it.
- `resolve(item, Answer|Approve|Deny)` routes an answer: a local question
  mid-turn is a reply in its Talk thread; daemon items go over the socket
  (`answer` posts the reply in the mission's Talk thread, `held`,
  `resume`); otherwise the matching slash command runs.
- An approval from another terminal (`ctrl+g`, a peek's `y`, `meccha
  approve`) marks the held call `allowed`; the mission uses it on its
  retry only after the same re-check as an `/inbox` approval
  (`daemon::held::recheck`: deny rules and PreToolUse hooks again, the
  audit record, the egress grant for a fetch). Refused, it does not run,
  the entry is `rejected` and the agent is told not to retry.
- Notification text (terminal, hooks, `notify.command`, desktop), the
  announcement line and window titles go through
  `security::secrets::redact`: a registered secret leaves only as its
  stand-in.

## `ctrl+g` and the attention line

- During a turn, one line in the live region: the oldest item with the key
  that acts on it (`? Q3 Store: SQLite or Postgres · default SQLite in 3m ·
  ctrl+g to answer · /inbox`, amber), after a count when more wait (`? 2 need you ·
  Q3 Store: …`). When it is too wide `/inbox` goes, then the subject is cut;
  the time left and the key stay. The idle footer reads
  `1 needs you · ctrl+g to go · 2 running · ↓ to view`.
- `ctrl+g` (idle or mid-turn) opens the oldest item: a question as the
  question dialog (options plus an editable Other), a held action as
  `Yes, run it as me` / `No, deny` / `Not now`, an escalation as
  `Resume it` / `Not now`, a review item as `/diff mission`. Keys pressed
  right after it are for the dialog (dialogs that open on their own ignore
  typing for a moment). Mid-turn the outcome is a line of its own (`✓
  Answered Q3 · SQLite`), not repeated when the agent reads it. With nothing
  waiting the footer says `Nothing needs you` for a moment.

## Agent panel additions

- Rows gain states: `? perf  Q3 Store: … · default SQLite in 2m`
  (`LAVENDER`), `✓ docs  Ready for review · /diff mission` (`SUCCESS`),
  `⏸ port  Paused by you · /resume all`, `◯ bench  Asleep · wakes …`.
  Sorted needs you, review, running, waiting, paused, asleep, done.
  Mission rows show `progress 12m ago` (the last observed progress).
- `space` peeks at the selected agent under its row: a question's options
  numbered (`1-N to answer · enter to view · space to close`), a held
  command (`y to approve · n to deny`), or a running agent's last three
  activities. `ctrl+x` twice stops the selected agent
  (`Press ctrl+x again to stop perf`).
- Unread: an agent with finished output since you last opened it has a
  bold name. Its session view opens with `· Since you last looked (14m) ·
  23 tool calls · edited lexer.rs, parser.rs`.

## Notifications (`src/alerts.rs`, `src/presence.rs`)

- Presence: present (focused, or a key in the last 2 minutes), idle,
  away (unfocused or idle for `missions.awayAfterSecs`, 600). Focus
  reports (`CSI ?1004h`) are on only while Meccha owns a TTY, off on exit
  and suspend; without them key idle time alone decides.
- Needs-you items notify when you are not present (bounded deferral:
  present and typing since the item appeared means you saw it), once per
  item, coalesced within 10 s (`Meccha · 3 things need you`); a
  permission dialog only after 6 s. Done events (a turn of 30 s or more,
  a background command, a mission) notify only when away. Viewing an item
  clears it (kitty closes its notification).
- Channels, detected per terminal: OSC 99 (kitty), OSC 777 (foot, WezTerm,
  urxvt, VTE), OSC 9 (iTerm2, Windows Terminal, ghostty, ConEmu, mintty),
  else the bell. Inside tmux the sequence is wrapped in DCS passthrough
  (and the bell rings too). Text is stripped of control characters.
- Settings (`settings.json` → `notify`): `channel` (auto, osc9, osc777,
  osc99, bell, off), `when` (away, always, never), `kinds` (question,
  held_action, permission_prompt, escalation, mission_done, idle_prompt),
  `desktop`, `command`. `daemon.notify` is read as an alias. `/notify`
  shows the result; `/notify test` sends one.
- The `Notification` hook runs for every delivered alert with
  `{message, title, notification_type}`.
- A daemon item that appears while the idle composer waits is painted
  once in the spacer row above it (several at once: `? 3 things need you
  · ctrl+g to go`; what already waited when the REPL opened is only in
  the footer), and the footer's count is repainted in place.

## Ambient status (`src/term_status.rs`)

- Window title, only for long-running work and only after 2 s:
  `? 2 need you · meccha`, `● Speed up the parser · meccha` (a mission
  turn), `✓ done in 4m · meccha` (a long turn that ended while you were
  away; cleared when you return). The previous title is pushed and popped
  (`CSI 22;0t` / `CSI 23;0t`).
- Taskbar progress (OSC 9;4) only in Windows Terminal, ghostty and ConEmu:
  warning while something needs you, the criteria fraction or
  indeterminate while a mission runs, error after a failed long turn.
- `terminal.title`, `terminal.progress` (default on) turn them off.

## Coming back (`src/catchup.rs`)

```
● While you were away · 2h 14m
  ⎿  Needs you   Q3 Store: SQLite or Postgres · default SQLite in 2m · ctrl+g
     Met         C2 Parser 2x faster · observed: cargo bench --bench parse
     Decided     D2 Cache layout → per file · by 3 advisers · /mission decisions
     Changed     7 files · +412 −96 · 3 commits on meccha/perf · /diff mission
     At risk     cargo test -p lexer failing since 13:40
     Spent       1.2h · 410k tokens
     … timeline of 41 events · /catchup
```

- Printed when you come back (focus regained) and something
  long-running changed; on open it replaces the digest notice when daemon
  missions changed since a saved look (a first open has nothing to
  compare with, and what needs you is already in the footer). Rows in
  this order, each cut with `…`, never wrapped; agent prose only in the
  `/catchup` timeline, labelled `(agent-claimed)`. What you last saw is
  kept per session and, for daemon missions, in `daemon/seen.json`.
- Coming back with a key (no focus reports, or the first key after
  `awayAfterSecs`) folds it to one line above the composer, and the key
  goes on: the block never cuts into typing, eats a `ctrl+d` or drops
  keys read ahead.
  `● While you were away · 2h 14m · needs you, met, changed · /catchup`
- The timeline leaves out what you did yourself (answers, approvals,
  pauses, resumes, steers, reviews) and status changes that repeat a wake.
- `/catchup [since]` prints it with the timeline (`/catchup 2h`).

## Questions while you are here or away

- A question asked while you are present gets `questionDeadlineSecs`
  (300) with its countdown; asked while you are away it follows the
  unattended rule at once (the agent decides, told what its advisers say;
  what cannot be undone still waits). A daemon mission asking while
  someone sits at an attached REPL gets the attended window (clients
  report `{"op":"presence","state":…}` on their subscription).

## Review-first endings (`src/review.rs`)

```
● Mission met · Speed up the parser 2x · 3h 12m
  ⎿  Review      7 files · +412 −96 · 3 commits on meccha/perf · /diff mission
     Verified    3 of 3 criteria (observed) · 4 of 4 checks passed at the audit
     Decided     2 without you · /mission decisions
     Next        a SIMD lexer would buy about 30% more (auditor)
```

- A turn that finishes the session's mission prints this block. The final
  report starts with the same header (`Summary`, `Decided`, `Next`,
  `Review`), the detailed sections below.
- `/diff mission` (and `/diff since <ref|2h>`): the changes since the
  mission's base commit, grouped by directory; test, CI and criteria files
  flagged `⚠ test file` (the tamper diff's `protected_kind`); lock and
  generated files collapsed to one row; then the viewer, one collapsible
  block per file (enter expands). Opening it clears the review item.
  `/diff` with no argument is unchanged.

## Digest v2

```
Meccha digest  Tue 23 Dec · since you last read it (14h)
  2 need you · 1 ready for review · 3 running · 1 asleep · $4.10 today

  Needs you
    ? perf     Q3 Store: SQLite or Postgres · waiting 3h · ctrl+g or meccha answer 3f2a Q3
  Ready for review
    ✓ docs     Rewrite the CLI help · 3 of 3 met · /diff mission
  At risk
    ⚠ port     no observed progress for 9h · 2 crashes · /mission
```

- `/digest` builds it now, from records, since you last read it (not only
  the 3 a.m. file); the "for you" block stays under about 100 words;
  `/digest all` adds the per-mission detail rendered (not raw markdown).
  The daily file leads with the same block.

## Last observed progress (display only)

- `MeasuredRecord.last_progress {at, what}`: a criterion met, a failing
  check that now passes, the test pass count going up, a commit. Shown as
  `progress 12m ago` on mission rows, `Last progress  2h ago · C2 met` in
  `/mission`, `no observed progress for 9h` in the digest. It never
  stops, nudges or prompts the agent and never reaches the prompt.

## From a shell or a phone

- `meccha inbox [--json]` numbers what needs you in the daemon's missions
  and in the project of the current folder (what a session there asked,
  from its Talk store; no daemon needed), in the rows of `/inbox`
  (`attention::rows`). `meccha approve|deny 1 2`, `meccha approve all`
  (commands that stay in their project, never what leaves it), `meccha
  approve 2 --always` and `meccha answer 3 <answer>` act on the numbers of
  the last list, also when the list has moved on. By id: `meccha answer
  [<mission>] <Q> <answer>` and `meccha approve|deny [<mission>] <id>`: the
  mission's id is needed only when two of them have the same question id,
  and a held action is named by its id or the start of it. `meccha daemon pause|resume
  [<mission>|all]`, in the command-line grammar.
- An answer or a press on any surface ends the wait on every surface: the
  footer, `/inbox`, `ctrl+g` and `/mission` drop it at once, though the
  mission reads it at its next step. An idle session paints `✓ Q1 answered:
  Postgres · from another terminal · ctrl+g to continue`.
- A stopped daemon mission waits for nothing: its questions and held
  actions leave the lists and come back when it is resumed. A finished
  mission closes the questions no one answered (here and on Talk); a held
  action stays, since approving it still does something.
- An approval from anywhere allows that exact call once: the held entry
  becomes `allowed`, the agent is told to run it again, and the permission
  check consumes the allowance.
- The notify `command` receives the payload as JSON on stdin and in
  `MECCHA_NOTIFY_ID`, `_KIND`, `_TITLE`, `_BODY`, `_MISSION`, `_CWD`,
  `_OPTIONS` (JSON) and `_REPLY` (the command that answers it). A phone
  recipe with ntfy:

  ```json
  {"notify": {"command": "curl -s -H \"Title: $MECCHA_NOTIFY_TITLE\" -d \"$MECCHA_NOTIFY_BODY · $MECCHA_NOTIFY_REPLY\" ntfy.sh/<your-topic>"}}
  ```

## Pause all, approve with a note

- `/pause all` pauses this session's mission and every daemon mission
  (`⏸ Paused 3 missions · /resume all`); `/resume all` resumes the ones it
  paused. Typed mid-turn, the session's mission pauses at once.
- In a permission dialog, `tab` on an option attaches a note
  (`Add a note for Meccha`); the agent reads `User approved with a note:
  …` in the tool result.
- `/permissions` lists what you approved most this session
  (`Approved most: Bash(cargo test:*) · approved 5 of 5`); enter saves it
  as a project allow rule in `.meccha/settings.local.json`.
