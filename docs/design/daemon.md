# Daemon

`meccha daemon start|stop|status` runs missions in a background process
that survives the terminal closing (`src/daemon/`). No systemd: `start`
spawns `meccha daemon supervise` in its own session (setsid), output to
`daemon.log`; the supervisor is a watchdog that holds `daemon.lock`
(flock), writes `daemon.pid` (PID + start time), and runs `meccha daemon
serve` as its child, restarting it with backoff (1 s doubling to 60 s; after
5 restarts in 10 minutes it notifies and tries every 10 minutes). A daemon
that was cut off with missions left (the computer was restarted) is started
again when Meccha next opens; one the person stopped is not. Everything lives
under `<config dir>/daemon` (`MECCHA_CONFIG_DIR` honoured). `stop` asks over
the socket; a running mission is resumed warm on the next start, not
counted as a crash.

Command line (command-line output grammar):

```
  ✓ Daemon started
    It keeps running after this terminal closes · meccha daemon status

  ✓ Daemon running              pid 4130 · 1 of 2 slots in use · 1 agents in memory

  · Daemon not running
    Start it with `meccha daemon start`

  ID        STATUS    WORKED  GOAL                         DETAIL
  3f2a9c1e  parked    2.1h    Speed up the parser 2x       wakes when job bg_3 ends
  a81b07d2  needs you 40m     Port the renderer            only you can settle what is…
```

`meccha mission "<goal>"` starts the daemon if needed and submits the goal
(`✓ Mission 3f2a9c1e started`). `meccha daemon steer <id> <text>`,
`daemon cancel <id>`, `daemon resume <id>` take a mission id prefix.

## Attach

When `meccha` opens and a daemon answers, its missions (agent type
`mission`, description = goal) and their subagents are merged into the
session's subagent records, so they appear exactly like local agents: the
idle footer `N agents running · ↓ to view`, the agent panel after a turn,
`/subagents`, and the live session view. Typing in a daemon agent's view
steers it over the socket (a sleeping mission wakes with the message);
stopping it stops it in the daemon. Parked missions are listed as
`parked` with a muted `Asleep · wakes when …` note; missions that need the
human say why. The daemon builds each mission root's record from the same
`AgentEvent` stream a local turn renders and pushes record snapshots over
the socket when anything changes. Notifications ring the bell in every
attached session.

A new digest prints one muted line under the welcome:
`The daemon wrote a digest of its missions · /digest to read it`.
`/digest` prints the latest digest and marks it read.

## Missions in the daemon

- Unattended by definition: `Runtime.unattended` (also true for `-p`). The
  `Wait` tool is offered only to unattended runs, so attended sessions'
  tool lists are unchanged. Permission asks nobody can answer go to the
  held-actions queue (`<session>/held.jsonl`), notify the human, and tell
  the agent to carry on with other work. Default permission mode
  `acceptEdits` (`daemon.permissionMode`).
- Journal (`<session>/journal.jsonl`, daemon agents only): an intent before
  each tool call and an outcome after, fsynced, plus one `turn` record per
  model call with the model that answered. On restart, calls the log left
  open are resolved: no intent → "never started"; read-only tools (Read,
  Grep, Glob, read-only Bash, …) re-run; background Bash reattaches to its
  managed job; everything else is "Interrupted by a crash or restart while
  this call ran: its effects are unknown. Verify the real state …".
  Resolutions are journaled and the repaired history is snapshotted.
- Wake-ups: `Wait {condition, reason, then}` with `job`, `process`
  (PID + start time), `file`, `time` (`after_secs` or `at`), `cron` (5
  fields, local time), `command` (polled every `every_secs`, default 60,
  exit 0 or output change; must be runnable without approval), `inbox`
  (`<session>/inbox.md`), `provider`. A wait with no condition is refused
  with "keep working on something else". `then: "park"` (default) ends the
  turn after the batch; `continue` keeps working and parks only if the turn
  ends first. A parked mission holds no slot and no memory; on wake it is
  rebuilt from its session, ledger and journal, and opens with a
  `<wakeup>` delta (why, how long, git HEAD/commits, working-tree changes,
  jobs that ended, model change, messages from the human) followed by
  `shift::rebuild` ground truth (every wake-up is a shift). Subagents and
  headless runs block in place on a Wait with their slot lent. A `job` is
  any task id a tool handed out: a managed job by its record, another command
  by what this process knows of it, a background helper by its report. One
  nothing is known of after a restart wakes the mission, which is told so.
- Long jobs: in the daemon `Bash(run_in_background)` is a managed job: own
  process group, not stopped when Meccha exits, a wrapper records the exit
  code, `<session>/jobs/<id>.json` records PID, PGID, start time, command,
  log. BashOutput/TaskStop work on reattached jobs.
- Supervisor (`daemon.crashWindowSecs`, default 3600): a crash (panic, or a
  turn that failed for a reason other than an outage) restarts from the
  journal; the second within the window restarts from the brief in a fresh
  session; after the third it pauses as a stalled one does, then starts
  again from the brief, and the person is told once. A mission that merely stops short (goal open, an audit gap, no more turns, a server that
  is up but fails every request) does not call the user: it parks and tries
  another way after 1, 4, 16, 64 minutes and so on up to six hours
  (`daemon.stallPauseSecs` sets the first), so a goal that cannot be met
  costs a few turns a day. Each try is told how the last one ended; from the
  second on independent advisers say what they would try. A newly proven goal
  or a word from the user starts the count again. After four in a row the
  user is told, without being asked for anything, and again after every eight
  more; it goes on until it is done or they stop it. It needs them only for
  what is theirs: a held action, a decision that cannot be undone, a budget.
  Subagents in the
  daemon run under the same policy and escalate to their parent as the tool
  result.
- Circuit breaker (per endpoint): 5 consecutive connection/network/5xx
  failures (`daemon.breakerThreshold`) open it; auth and other 4xx never
  trip it. Daemon model calls retry 3 times (`daemon.providerRetries`),
  then the mission parks on `provider`. After 30 s (`daemon.breakerCooldownSecs`,
  doubling to 600 s on failed probes) one GET probe decides (any answer
  under 500 is up). The model is pinned per mission and changes only at a
  wake-up, recorded as a model swap.
- Budgets (`daemon.budget.{agent,mission,day}` with `tokens`, `hours`,
  `usd`; `missionDays`, default 7): local servers have none unless the
  person sets one; hosted with pricing defaults to $10 / $50 / $25; hosted
  without pricing to 20M / 100M / 50M tokens. Hours are working time, not
  sleep. Pace goes into `turn_context()` (`Budget: 38% of this mission's
  budget used, day 2 of 7 · 12% of today's`). Over a daily budget the
  mission sleeps until midnight (checked between the steps of a turn, not
  only between turns); over the mission budget it waits for the
  human. Both notify; nothing is killed.
- Concurrency: `daemon.maxAgents`, default 2 on a local server (lowered by a
  measured throughput curve), the swarm's hosted fan-out (8) otherwise.

## Janitor, digest, notifications

- Janitor at `daemon.janitorHour` (default 3): removes worktrees Meccha
  recorded (`janitor::register_worktree`) for missions finished over 7 days
  ago when clean; prunes git's stale records only when every stale record
  in that repository is one of Meccha's; stops jobs of finished missions by
  recorded PID + start time only; rotates `daemon.log` at 10 MiB (3 kept);
  warns below `daemon.diskWarnMib` (2048) free.
- Old copies for undoing (`janitor/copies.rs`) are not part of the nightly
  run: they go only after the person's yes (`/tidy`). `undo.lock` in a
  session's folder is held by the program that has the session open.
- Digest (`digests/YYYY-MM-DD.md`), written at the janitor hour when
  anything changed, from records only: per mission status, spend, what it
  waits on, why it needs you, criteria claimed done vs observed with
  current evidence, the measured record, held actions, model swaps, crashes
  and restarts, a timeline; then notifications.
- The digest leads with the "for you" block (see [Supervision](supervision.md#digest-v2) → Digest
  v2); mission detail follows under `## Missions`.
- Notifications (`daemon.notify`, also read as `notify`): in attached
  sessions the REPL notifies through the terminal, presence-aware, from
  the attention items (see [Supervision](supervision.md)); without that, `bell` (default
  on); `desktop` (default off): `notify-send` with arguments on Linux,
  a fixed PowerShell toast script on WSL that reads the text from
  `MECCHA_NOTIFY_TITLE`/`MECCHA_NOTIFY_BODY` (passed through `WSLENV`);
  `command`: a shell command run with the payload as JSON on stdin and
  `MECCHA_NOTIFY_ID`, `_KIND`, `_TITLE`, `_BODY`, `_MISSION`, `_CWD`,
  `_OPTIONS`, `_REPLY` set (never interpolated into the command line).

## API for the missions layer

- `Runtime.unattended`, `AppState.daemon.in_daemon()` / `.mission_id`.
- `daemon::notify::notify(Kind::{Question, HeldAction, Escalation, MissionDone, Warning}, title, body)`.
- `daemon::held::{hold, list, pending, resolve, find_allowed, recheck}`.
- Socket ops for supervision: `attention` (items), `answer {id, q, text}`,
  `held {id, h, decision: approve|deny}`, `pause {id}`, `pause_all`,
  `resume_all`, `reviewed {id}`; on a `subscribe` connection the client
  sends `{"op":"presence","state":"present|idle|away"}` on change, and
  every `records` broadcast carries `attention`.
- `daemon::mission::MissionSpec {goal, cwd, model, permission_mode, ledger}`;
  `daemon::client::submit(&state_dir(), &spec)` over the socket, or
  `daemon::server::Daemon::submit` in-process; `client::steer`,
  `client::stop_agent`, `client::request(&dir, json!({"op": "status"}))`.
- Waits: `daemon::wake::{parse_condition, check, Wait, Condition}`; a root
  agent's registered waits are in `AppState.daemon.waits`;
  `daemon::should_park` ends its turn.
- `daemon::janitor::register_worktree(state_dir, repo, path, mission_id)`.
- Socket protocol: see `src/daemon/server.rs` (ping, status, submit, steer,
  stop, resume, records, subscribe, shutdown).
