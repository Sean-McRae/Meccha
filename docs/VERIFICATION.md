# Meccha end-to-end verification

Date: 2026-12-20
Crate: `meccha 0.2.0` (Rust, Linux x86_64, Rust toolchain 1.100.1)
Model server: Arcane `0.42.11` at `http://192.168.68.76:8731`, model `crucible`, keyless auth
Provider config written to `~/.config/meccha/config.json`:

```json
{
  "protocol": "anthropic",
  "base_url": "http://192.168.68.76:8731",
  "model": "crucible",
  "small_model": "crucible",
  "auth": "none",
  "max_tokens": 32000,
  "context_window": 524288
}
```

All fixtures and raw logs were written under `target/e2e/` (gitignored) during verification. The project was later moved to `/home/wsl/meccha/meccha`, the old `target/` directory was removed, and the project was rebuilt and retested from the new path. The commands below were run from the crate root with `./target/debug/meccha`.

## Unreleased — release review of 0.10.1

Two reviewers and a set of live tasks scored the candidate against 0.10.0.

- **Undo keeps later edits by others.** `/undo` and `/rewind` compare each
  file with what Meccha left; a file someone else changed since stays as it
  is, now or in a resumed session (`undoing_never_takes_a_later_change_…`).
- **Keys stay with their server.** The shell's `OPENAI_API_KEY` went to any
  OpenAI-compatible server on the second start, and `config set-provider`
  carried the old server's key to a new address. Every path is covered by
  `a_key_goes_only_to_the_server_it_belongs_to`.
- **A transcript that cannot be written is said** when it happens and at
  exit, and is written in full once there is room.
- **Notebook edits.** Deleting a cell reported success and wrote nothing;
  inserting one could not be undone (`every_notebook_edit_is_written_…`).
- **Shortened long options** (`sort --outp=f`, `file --comp`) count as the
  whole option when deciding whether a command only reads.
- **Checks pass the permission gate.** A criterion's `check` ran a push the
  user had just refused. All agent-written commands Meccha runs go through
  one gate (`a_check_passes_what_the_same_command_passes`).
- **Two missions in one project** shared `@steward` and got each other's
  answers (`two_missions_in_one_project_get_their_own_answers_…`, which also
  covers answering while paused and that a cancelled mission stays so).
- **File waits survive a restart.** A 128-bit number inside a tagged enum
  could not be read back (`every_kind_of_wait_survives_a_restart`).
- **Read-only list**: `test -v`, `printf -v`, `--compress-prog`, `--pager`,
  `-toolexec` and `cargo --config` run programs, so they ask.
- **Outgoing data**: host names, uploads to an address a page showed, `$NAME`
  of a secret, `/dev/tcp` and inline programs
  (`data_does_not_leave_in_a_host_name_a_shown_address_or_a_variable`).
- **A copied repository's `.git/config`** runs nothing when Meccha looks
  (`a_shipped_git_config_runs_nothing_when_meccha_looks`).
- Approvals carry a MAC and work once; an agent is recognized by its parent
  processes too; one failed call is an outage, not a crash; budgets hold
  inside a turn; a failed audit says what is missing; committed lessons are
  labelled as the repository's.
- An answer given in another terminal continues a paused mission on ctrl+g,
  and stands when a dialog for it is still open.
- A config file with a mistake is named instead of "No API key"; an address
  that is not one is refused; a reply cut at the output limit says so;
  `/context` counts tool definitions; two terminals keep both histories.

## Unreleased — memory credit

Credit for lessons, skills and notes (`src/memory/credit.rs`), and checking doubtful notes while the daemon is idle (`src/memory/verify.rs`). Design: "Durable memory" in DESIGN.md.

- **Prompt unchanged.** First request of `meccha -p hi` in a project with lessons, a note, an index and a skill, captured on a local server from the build at 81fab3f and from this one: system prompt 18,371 bytes both times, tools and messages identical too; the same with 50 turns in the credit log. Only the session id in the scratch path differs between any two runs.
- **Credit through a real agent loop** (`memory::credit::tests::a_turn_whose_checks_settle…`, scripted model): red then green is a pass, a turn without a check logs nothing, a note the agent edited is not credited to it, a project with only an old `lessons.jsonl` gets ids and its lessons file and prompt stay as they were, and the model cannot write the log.
- **How often a suggestion is wrong** (`harmless_entries_are_rarely_flagged…`, 400 simulated projects per row, 150 turns each, looked at after every turn, sessions easier or harder at random; base is the pass rate without the entry):

| Entry | Base 30% | 50% | 70% | 90% |
| --- | --- | --- | --- | --- |
| No effect, loaded on demand: suggested for removal | 2.5% | 3.2% | 3.2% | 0.2% |
| No effect, always loaded once recorded | 2.2% | 3.0% | 0.8% | 0.0% |
| The same by the plain tally (10 turns, more failed than passed), on demand | 98.8% | 79.0% | 27.5% | 0.2% |

  A strongly harmful entry (3 on the logit scale: 90% passes become 31%) is found in 98.5 to 100% of projects, after a median of 42 to 60 turns. A moderate one (1.5: 90% become 67%) is found in 68 to 72% at base 70% and 23 to 27% at base 90%, because it still passes more than it fails there. The simulation does not cover a project that gets harder just when a lesson is recorded.
- **Checking notes, mechanics** (12 notes: 6 wrong and refuted by the history, 6 right but suspicious; scripted model): with right answers, precision 6/6 and recall 6/6 in 12 calls, notes and index corrected on disk, then nothing left to ask. A model that rewrites every note with an invented figure changes no note's text; one that cites nothing, or ids it was not shown, changes nothing at all. Web-tainted events are never offered, an event older than the note cannot refute it, and an untrusted note stays untrusted and out of the index.
- **Daemon** (`daemon::server::tests::doubtful_memory_is_checked_only_when_idle…`): no model call and no runtime built with no memory, no note in doubt, a session in use, a mission queued, the day's budget used up, or no missions; one call when idle, charged to the day and shown in the digest; nothing more that day.
- **Live judgement on Arcane** (`crucible`, three runs under 100 s, the same 12 notes, each judged at least once; the last two through `meccha daemon serve`):
  - Five of the six wrong notes were acted on correctly the first time (four corrected, one marked suspect), and none of the six right ones was changed: precision 5/5, recall 5/6.
  - The miss was a note already contradicted by the session that wrote it. The prompt did not say that those older observations count; now it does, and that note was corrected in the third run. That is one retry of one case, not a new measurement.
  - About 700 to 1,000 tokens a note, and 5 to 16 s each on average on the shared server.
- `/memory` and `/memory credit` looked at in tmux at 80 and 100 columns.

Full suite in parallel parts, with other builds running: 1450 passed, 2 failed, both timing tests outside this change (`tools::terminal::tests::a_python_repl_keeps_state_and_shows_only_changed_rows`, `browser::stream::motion::tests::wait_change_and_stable_follow_pushed_frames`); each passes 3 of 3 alone. No compiler warnings.

## Unreleased — search quality

Measured 2026-12-24 with `live_search_bench` (`src/research/live_bench.rs`, ignored by default) over 36 queries in unrelated fields (`tests/fixtures/search_queries.json`). The queries and the pass rules were written before the first measurement; a third is held out and only its totals were looked at. good@5: an on-topic page that is not a home, login or store page in the first five; p@5: share of such pages in the first five; primary@8: a page of an authoritative host in the first eight. Debug build, one search every 3 s plus its own time, from a machine whose load was 6 to 18.

| Set | Version | good@5 | p@5 | primary@8 | no results | median | p90 | max |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| tuning (24) | before | 3 | 0.07 | 15 | 0 | 1.77 s | 12.05 s | 13.30 s |
| tuning (24) | after, first run | 24 | 0.93 | 22 | 0 | 1.04 s | 1.80 s | 4.06 s |
| tuning (24) | after, final ranking, network down for two queries | 22 | 0.84 | 21 | 2 | 1.23 s | 6.07 s | 12.08 s |
| held-out (12) | before | 2 | 0.10 | 8 | 0 | 0.75 s | 12.05 s | 13.09 s |
| held-out (12) | after, final ranking | 12 | 0.92 | 11 | 0 | 1.29 s | 1.94 s | 2.33 s |

primary@8 does not ask for the topic, so an engine that answers with a brand's own front matter scores there: the 15 and 8 "before" are mostly that. The rule was left as fixed.

Root cause, in order of weight:

- **Bing's feed answers the first word or two.** "snow globe 3D render realism glass dispersion caustics techniques" returned Wikipedia's Snow, ski reports and the SNOW share price, the same with every header, market and User-Agent tried, and in the HTML page too. It is not the parser or the request.
- **It was the only engine left.** DuckDuckGo answered HTTP 202 with a challenge, Mojeek a CAPTCHA, Marginalia's old endpoint timed out (the 12 s in the p90). Nothing compared an answer with the query, so ten home pages counted as a success.
- **The re-query made it worse.** It quoted words with digits: `-16 LUFS` became `-"16" LUFS`, which means "leave out 16". It doubled the requests and never helped in this set.

Each candidate alone on the tuning set (good@5 / p@5 / median): Exa 24 / 0.85 / 0.81 s, Parallel 24 / 0.88 / 0.76 s, You.com 23 / 0.91 / 1.10 s, Firecrawl 24 / 0.89 / 3.44 s, Mwmbl 16 / 0.39 / 0.86 s, Wikipedia's search 5 / 0.05. Refused when tried: Brave, Startpage, Qwant, Ecosia, Yep, Yandex (block or challenge). Left out because their robots.txt keeps programs off search: Right Dao, Swisscows, and from the default chain Bing and Mojeek.

Seen while measuring:

- Exa's and You.com's free allowance ran out in the middle of runs (after 10 to 13 searches at this pace on top of earlier tests); Parallel and Firecrawl took over without a lost query, and Exa came back after its cooldown.
- The machine's own network dropped several times (`example.com` failed too, also while nothing was searched). The first version then left every engine on cooldown and went on failing after the network was back: one tuning run got 13 of 24 with 11 empty. Fixed (`chain::tests::after_an_outage_engines_are_asked_again_but_blocked_ones_rest`); in the final run two searches fell in a drop and the next one worked.
- With only the open indexes (Mwmbl, Marginalia, DuckDuckGo), as when every agent endpoint is used up: 9 of 24, 14 without results, some of them in network drops. That is the floor, and it is weak.

Live on Arcane (one run, 35 s): WebFetch of a guessed PostgreSQL docs URL got the 404 with the real `indexes.html` link; a search kept to `sqlite.org` returned `partialindex.html` first; "what loudness should a podcast be mastered to" returned Apple's own audio requirements among the results.

Changed at merge, after reading the vendors' own docs: Parallel is asked at `mcp.parallel.ai/mcp` (the address first used is kept for existing users) without a conversation id, and You.com is opt-in, because it offers its keyless endpoint for evaluation. No vendor's terms of service were reviewed. The held-out set again, once, with Firecrawl's allowance already used up, Marginalia rate limited and DuckDuckGo challenging: good@5 11 of 12, p@5 0.85, primary@8 9, median 1.72 s, p90 6.07 s. In the one miss Exa, Parallel and Mwmbl timed out together; its error told the agent to reword the query, which is fixed (`tools::web::tests::engines_that_never_answered_say_nothing_about_the_query`).

Tests, all from recorded answers or scripted timing: `research::backends::tests` (every parser, spent allowances, requests), `research::chain::tests` (stopping, hedging, replacing, outages), `research::rank::tests` (off-topic answers, passages, public bodies), `research::tests::searches_split_into_words_and_sites`, `citations::tests::a_missing_page_gets_the_sites_own_links_to_similar_ones`.

Full suite in four parts side by side at load 20 to 26: 1456 passed, 2 failed, 15 ignored. The two are outside this change and passed 5 of 5 alone: `agent::talk_tests::two_workers_ask_each_other_mid_task_and_both_finish_with_the_answers` (its deadlock time limit) and `browser::stream::motion::tests::wait_change_rearms_a_quiet_cast_between_slices` (also seen under load for v0.10.0). No compiler warnings.

## Unreleased — playtest

The merged 0.10.0 driven as a person would, in tmux at 80x24, 120x40 and 50x24 against a scripted local model server: first start with and without a provider, a cloned repository with its own settings (trusted and restricted), an edit with approve / deny / approve with a note, undo after a resume, long output, resize and steering mid-turn, Esc, Ctrl+Z, a mission with questions and a held `git push` answered from `ctrl+g`, `/inbox` and a second shell, a daemon mission, subagents (panel, peek, view, stop), every slash command and every `meccha` subcommand with a wrong argument, and a quick turn (none of the long-running UI). Fixed (the test is named where there is one; the rest was checked on screen):

Wrong results
- Audits: "Omitted requirements: none" followed by any other line counted that line as an omitted requirement, so a met goal failed its audit (`autonomy::audit::tests`). Behind it: the pre-registered expectations were put on a copy the gate never read, so an expectation the auditor left untested still passed (`agent::autonomy_tests::an_untested_pre_registered_expectation_…`).
- A question or held action from a subagent never reached Talk, so `/inbox` and other shells could not see it (`talk::tests::an_agent_without_an_identity_speaks_through_the_one_above_it`).
- An answer given in one place left the others asking: the footer, `/inbox`, `ctrl+g` and `/mission` kept the item until the mission read it (`talk::tests::a_question_answered_anywhere_stops_needing_you_everywhere`, `…a_held_action_pressed_elsewhere…`).
- A held action decided with `ctrl+g` mid-turn reached the agent only after the turn, as a typed `/mission deny h…`; it is now applied at the next step like any other press (`talk::tests::a_held_action_pressed_elsewhere…`).
- `meccha inbox`, `answer`, `approve` and `deny` saw only daemon missions; they now cover the session in the current folder, need no mission id unless two missions share one, and take the start of a held id (`tests::answer_and_approve_take_a_mission_only_when_two_have_the_same_id`, `daemon::held::tests`).
- `/undo` and `/rewind` forgot everything on resume, and two edits in the same moment could share a backup file (`tools::tests::a_resumed_session_can_still_undo_and_backups_never_collide`).
- After Ctrl+Z, `fg` stopped again at once about half the time: the stop signal was sent twice (`input::tests::a_suspended_meccha_runs_again_after_one_fg`).
- Keys typed right after `ctrl+g` were dropped by the guard for dialogs that open on their own (`select::tests::a_dialog_opened_by_a_key_takes_the_next_key`).
- A misspelt or misplaced key in `config.json` was ignored and then deleted at the next save; it is named at start and kept (`config::tests::keys_that_do_nothing_are_named_and_kept_when_the_file_is_saved`).
- A stopped mission, and a finished one with a question no one answered, still "needed you" (`attention::tests::a_stopped_mission_waits_for_nothing`, `agent::talk_tests::a_denial_from_elsewhere_is_told_once_and_a_finished_mission_asks_nothing`); the second also covers Meccha announcing its own record of a denial as a new message.

Clearer
- One wording: *needs you*, *to review*, *held for you*, instead of "for you", "waiting for you", "pending" and "Answer ▸" by surface. One live line instead of three saying the same (`attention::tests::a_narrow_attention_line_keeps_the_time_left_and_the_key`).
- Mission questions and held calls show as themselves, not as JSON-like results in error red plus a repeated notice (`render::tests::mission_questions_and_held_calls_read_as_what_they_are_for_the_user`).
- The mission strip says `audit next` or `audit found 2 gaps` instead of "2 of 2 met" while the goal is not confirmed (`interactive::views::tests::the_strip_does_not_call_an_unconfirmed_goal_met`); `/mission` lists the gaps.
- Narrow terminals keep the retry countdown, the time left and the key; `/` descriptions wrap to a second row; tables and `doctor --model` fit the terminal; CLI output shares one indent.
- An answer by number is confirmed by its option (`Answered Q2 · Keep it`).

Suite in three parallel parts: 1459 passed, 1 failed (`tools::browser::tests::each_agent_drives_its_own_tab_on_one_lazily_started_browser`, which reads the tab list right after closing a tab: passed in the two full runs before it and 8 of 8 alone). No compiler warnings. Live on Arcane: one edit turn (polish, read, edit, permission dialog, Esc) and `meccha doctor --full`; missions were driven against the scripted server only.

## Unreleased — test speed

Branch `test-speed`, from 81fab3f. 12 cores, shared with other agents' builds the whole time, so every figure has its load average. An idle machine was never available: the one-minute target could not be checked.

**The whole suite** (`cargo test` order, one binary after the other): 243 s at load 4-10 before; 87 to 200 s at load 23-54 over the ten runs below (87, 91 and 97 s in the quietest three) after. The library tests: 86 s before, 33 s after at load 9-12; their CPU time 267 s before, 111 s after.

**Slowest tests** (seconds in a full run: before at load 4-10, after at load 35-51):

| Test | Before | After | Where the time went |
|---|---|---|---|
| `org_tests::blind_brainstorm_generators_…` | 61.3 | 1.7-3.6 | CPU: a regex compiled per tool and permission pattern |
| `collab_tests::a_question_nothing_can_run_…` | 54.6 | 2.1-2.6 | the same |
| `org_tests::a_steward_cycle_…` | 51.6 | 5.1-6.6 | the same, and Talk polls |
| `mission_tests::the_collective_decides_…` | 45.0 | 2.7-3.3 | the same |
| `talk_tests::two_workers_ask_each_other_…` | 44.4 | 4.5-6.0 | the same, and Talk polls |
| `collab_tests::a_reviewers_confirmed_finding_…` | 43.8 | 4.9-5.8 | the same |
| `browser_wp5` (each test) | up to 59.8 | 4-22 | queued behind one Chrome at a time |
| `browser_wp3::frames_keys_and_frame_act` | 51.4 | 15-17 | the same, then real waits |
| `browser_wp3::keys_typing_…` | 19.8 | 14-15 | an 11 s key hold, now a test of its own beside the others |

**The hang** has two causes, both reproduced:

- `mock_server::PORT_LOCK`: a test held it for reading and took it again inside `MockServer::start`; a test queued for writing in between stopped both, and every mock server after them. `field_notes_recorded_… provider::tests` with 2 threads hung 5 of 5 times before, 0 of 8 after. The lock is gone: a dead port is a socket that is bound and does not listen. This fits the 12 waiting provider tests; that run itself was not seen.
- A product fault, caught in a full run: the reader of a language server or debug adapter started before the connection was stored. The answer to a request that came in between was dropped, and the server waited for it forever. The reader now passes the connection with each message (`code::transport::tests::a_request_sent_before_the_client_is_ready_is_answered`, which fails without the fix).

**Product faults the slow tests showed:**

- Permission wildcards compiled a regex per check, several times per tool and request: 60 tools against 30 patterns 29 ms, now 0.007 ms (`permissions::tests::wildcards_match_what_their_regular_expression_matches` compares the two).
- A reply ended when the connection closed, not at its last event. A server that kept it open cost the stall timeout (30 min by default), and then the finished reply was thrown away and asked for again (`provider::tests::a_reply_is_over_at_its_last_event_not_when_the_connection_closes`, which fails without the fix).
- `Board run` and Talk waits polled every 150 ms, saw a finished worker up to 1 s late and could miss a message. They are woken now.
- `Page::close` returned while the closed tab was still listed. The `close` action polled every 50 ms.
- Tool definitions were built on every request and call; History grep opened the log once per message; `/shot` decoded its picture twice.

**Bounds that measured the machine** now test what they stood for: CPU time of the thread for "parsed in linear time", a runtime without timers for the queue of a thousand agents, `loaded` for navigation, the frame's own time for freshness. Five stay clocks but are wider, each set at half of the timeout it must tell apart (60 s): the reflex reaction, `/state` lite, `wait_change` over the stream, `wait_for_visual_change` (3 to 4 s before, 30 s now) and `stop_loading` (5 to 30 s). They no longer notice a browser that is merely slower. Paced typing is judged by its shortest gap instead of its total.

**Found by repeating the suite under load** (each ended a series, was fixed, and the count began again):

- Two frames of a page that flips black and white look alike an even number of paints apart; the page now shows 512 different colours.
- A navigation judged by a 3 s clock (3.7 s seen), and the reflex loops by a 3 s reaction (5.9 s seen). Their baseline could also be taken too late; it is now taken while the pad cannot change.
- A 200 ms quiet window that the test's own picture encoding used up.
- Twelve Chromes beside four compilers put the 16 GB machine into swap: no Chrome answered within its 30 s, and 51 tests in two runs failed on that. A test binary now runs at most 8 (about 200 MB each). A machine that is out of memory for other reasons can still fail them.

By reading, not seen to fail: three tests gave a shell 800 ms to write its pid, and one ran `pkill -f` on a marker that the same test in another checkout shares.

**Consecutive full runs** (runs 3, 6 and 9 with six more busy processes of our own):

| Run | Own load | Load at the start | Seconds | Failed |
|---|---|---|---|---|
| 1 |  | 22.91 | 133.5 | 0 of 1448 |
| 2 |  | 39.00 | 140.2 | 0 of 1448 |
| 3 | yes | 43.61 | 200.4 | 0 of 1448 |
| 4 |  | 54.20 | 120.8 | 0 of 1448 |
| 5 |  | 41.10 | 113.9 | 0 of 1448 |
| 6 | yes | 48.97 | 107.8 | 0 of 1448 |
| 7 |  | 40.16 | 86.8 | 0 of 1448 |
| 8 |  | 33.45 | 91.4 | 0 of 1448 |
| 9 | yes | 33.33 | 113.2 | 0 of 1448 |
| 10 |  | 41.75 | 97.0 | 0 of 1448 |

**Building the tests.** The seven browser suites are one binary, `tests/browser/` (`cargo test --test browser browser_wp3::`), so an edit links six binaries fewer. After an edit under load, `-j 3`: a library edit 80 to 194 s (149 to 167 s before), a browser test edit 13 s. Tried and dropped: `opt-level = 1` for the image, regex and QR crates saved 6% of `browser_wp4`'s CPU time and cost about 80 CPU-seconds in every clean build; level 3 cost over 100 for the image crates alone.

## Unreleased — follow-ups from the 0.10.0 live checks

- `meccha update` from 0.9.0 to 0.10.0 through a real GitHub download: 2.9 s (15.7 MB), and "already the latest release" after it.
- Release build, live: opening example.com in the Browser and reading its heading and link took 25 s.
- A refused, held or invalid call is Meccha's own words: it is no longer tagged as third-party content and no longer taints the session (`agent::tests::a_refused_call_is_not_third_party_content`).
- WebFetch says when a page with little text also runs scripts it did not run (`tools::web::tests::a_sparse_page_built_by_scripts_says_what_is_missing`); the live run had searched proxy sites for a link that example.com adds with a script.
- Each release platform now builds and uploads on its own (`release-platform.yml`); for 0.10.0 the finished Linux builds waited for a queued Apple silicon machine and were uploaded by hand from the run's artifacts. Not run yet: the next release is its first use.
- GitHub had no Apple silicon machine for the 0.10.0 build (cancelled after 15 minutes without starting). The next release cross-compiles it on an Intel machine, so that binary is not started before upload; `platforms.yml` checks that target on every push.
- Output a shell command downloaded is recorded as untrusted in the episode log, and a learning written after reading it is untrusted too; other commands of the session keep their trust (`memory::consolidate::tests::what_a_command_fetched_never_becomes_a_trusted_learning`).
- Closing a tab waits until Chrome has destroyed it, not only detached it, so it is no longer listed for a moment afterwards. `tools::browser::tests::each_agent_drives_its_own_tab_on_one_lazily_started_browser` failed 3 of 12 before, under load.
- **Security, also in 0.10.0:** the daemon took answers and held-action decisions from any process of the user, so an agent's own shell could run `meccha approve` on an action held for the human. It now refuses those from a shell inside a Meccha session, as Talk already did (`daemon_guard::tests`, `daemon::server::tests::a_mission_that_asks_and_holds…`).

## v0.10.0 (2026-12-24)

The release tree, `cargo test --locked` in four parallel parts: 1438 passed, 1 failed (`browser::stream::motion::tests::wait_change_rearms_a_quiet_cast_between_slices`: the right answer in 1.4 s under the load of the other parts, against a fixed 1 s bound; 12 of 12 alone). The bound no longer depends on machine speed, and the test passes. No compiler warnings. `cargo check --all-targets` passed on macOS (Intel) for 9ad0ad9, before code tools, expert by default and the browser fixes were merged; the release workflow compiles and starts every published binary.

Live on Arcane: see "Expert by default" below. The parts, as each was verified on its own branch:

### Browser timing

Two live-Chrome tests failed now and then even when run alone. Both showed a real fault in `src/browser` (inherited from Pyris), a third was a wrong assumption in the test.

- **Keys lost to a focus thief** (`browser_wp3::frames_keys_and_frame_act`: 10 of 15 alone, always `"4"` for `"5"`).
  - Cause: `key_press` focused the frame, then waited out the release gap and read the landing report, and only then sent the keyDown. An ad frame that grabbed the focus in those 15 to 20 ms got the key. A trace of both frames' events shows every lost key arriving, trusted, in the ad: on the right session, in the wrong frame. In one case the steal came less than 1 ms before the key, so refocusing later is not enough. 14 of 240 presses in the nested-ad layout were lost.
  - `frame_act` `input` never refocused at all: 13 of 20 texts typed next to a thief were cut short while the result reported the whole text as typed.
  - Fix (`input/focus.rs`, `keys.rs`, `frames.rs`): refocus after the gap, and each refocus arms a guard in the isolated world that undoes a steal in a microtask, before the renderer can take the next key off its queue, until the key has arrived (at most 32 times). `input` holds the caret the same way, and follows the form's own focus moves. After: 0 of 600 presses lost, 0 of 50 texts cut.
  - Test: `browser_wp3::a_relentless_focus_thief_gets_no_keys` (a thief every 10 ms; before the fix 0 of 22 presses arrived).
- **Stale screenshots** (`browser_wp4::shot_rides_the_live_frame_store`: 15 of 15 alone here, 4 of 6 under a CPU load).
  - Cause: a shot took the next frame Chrome pushed, or the one a re-armed cast brings, on the grounds that it arrived after the request. A change needs two to three animation frames to reach the cast, so that frame can show the page from before it. In the failing runs the shot was frame 1, still blank, so the blank fallback wrote `screenshot.png`. The test had its own copy of the frame store; the real one had the same rule and served 15 and 16 stale pictures of 40.
  - Fix (`stream/screencast.rs`): a shot waits until four animation frames have run in the page and serves only a frame Chrome stamped after that, re-arming or capturing directly if none comes. If the page cannot paint (dialog, hidden, hung script) the old rule applies. A shot now takes about 60 ms on a repainting page and 110 ms on a quiet one (a direct capture: 80 to 100 ms); the tool texts said 30 ms and are corrected.
  - Tests: `browser_wp5::a_frame_fed_shot_shows_the_change_made_just_before_it`; the wp4 test now runs on the daemon's own frame store.
- **`browser_wp5::motion_finds_the_sprite_and_flags_full_repaints`** (28 of 34 alone): a test fault. It expected the sprite, at 3 px per animation frame, to move 40 px in 300 ms, which needs 45 fps. In the failing runs `motion` reported the 24 to 36 px it had really moved. The window is now the time the page needs for 90 px.
- After the fixes, alone: 20 of 20 for each of the three. The whole wp3, wp4 and wp5 suites passed 3 times each (load 3 to 25). `cargo test -j 2`: 1167 lib (13 ignored), 8 bin, browser 10 + 9 + 6 + 7 + 10 + 9 + 8, daemon 5, sandbox 4, update 1 passed, none failed.

### Expert by default

The trigger: the owner asked mech how to build a hyper realistic snow globe. The answer had clever late-stage tricks (glass IOR and fake dispersion, subsurface snow, caustics, negative fill, AgX, OptiX) but skipped what any 3D artist covers first: bevels and subdivision, procedural modeling, a PBR workflow, glass transmission, emissive lighting and soft shadows, a particle system, depth of field, bloom and grading. The person should never need those words. Research notes and sources: `~/src-ref/wave3/expert-craft.md`. In short, expert personas alone do not raise accuracy (Zheng et al.; Wharton "Playing Pretend"). What helps is stepping back to principles first (Step-Back, generated knowledge, Plan-and-Solve) and checking against a task-specific checklist (TICK/STICK, RLCF, Rubrics as Rewards, Self-Refine). Overthinking work (2412.21187) shows reasoning models spend far more tokens than easy work needs.

Nothing keys on a phrasing, a quality word or a field: no keyword lists, no per-domain tables, no classifier.

- **Stance** (`src/context.rs`). The `# Research like a scientist` heading is unchanged, so the model tiers that condense it to its first bullet still find it. That bullet carries the whole stance on its own: on every request the agent is the expert in the room, scaled to the work; small work gets that judgment silently (a short answer, no deliberating over checklists); work with stages gets the field's whole pipeline walked first, preparation to finishing, each stage's fundamentals named even when they seem obvious, depth spread evenly before going deep; the plan is settled quickly and a real check, not longer deliberation, confirms it; an expert knows the limits of what they know, so the research stance follows. The second bullet: supply the field's standards and terms wherever the person has not, in proportion, check against the field's checklist before presenting, and deliver what the person wants to end up with (an answer, an approach, a decision, a change, a finished thing) however it is worded. The stance is 3,222 bytes (2,373 before this work; budget 3,250); the bare prompt is 17.3k (budget 17,500).
- **Expert playbook** (`src/skills/expert.md`, built in, `Skill expert`): size it first; read the ask as the expert would; walk the field's whole pipeline; write the professional checklist; close gaps from current sources; build stage by stage; check before presenting; present in the field's terms. Subagents get the stance in their one-line note (`SUBAGENT_RESEARCH_NOTE`). The hidden mission rubric checks each criterion the way a demanding professional of its field would. The research playbook's per-domain starting points became field-agnostic ones.
- **Polish** (`src/polish.rs`) keeps the outcome the person wants, judged from the whole message however it is worded, and only makes the wording clearer. A dropped or shortened paste chip or code block is put back instead of failing the polish, and the prompt says a placeholder is content the agent receives. A first version also wrote a per-stage "quality bar" block into polished prompts; it was removed (see round 1).
- **Refusals** (`src/ui.rs` `DENIAL_GUIDANCE`): every refusal path (deny rule or `dontAsk`, a session that cannot ask, the user's no, the same inside Script and BestOf, held actions denied or refused on re-check) ends with one sentence: the decision is about the action, not the tool; the same check applies whichever tool, script or agent attempts it; continue with what is allowed, deliver, and say what could not be run or checked. Text only: no gate, detector or retry limit, and nothing permitted changed.

#### Live runs on Arcane (`crucible`), interactive TUI in tmux, polish on, `--permission-mode dontAsk`

Each run had a 200-second cap and ran in its own empty scratch directory. Run outputs, reference checklists and research notes were kept out of the agent's reach, and each run's session was removed before the next. (The first landing-page "before" run found and read the checklist while hunting the machine; it was discarded and re-run isolated.) Coverage is scored against checklists written before the runs (1 = named in the field's terms, 0.5 = vague): F = fundamentals, A = advanced moves.

Round 1 (12 runs) compared the 0.9.0 baseline with the first version, which had the quality bar:

| Prompt | Before | Round 1 (with quality bar) |
|---|---|---|
| snow globe, "hyper realistic", asked as a question | Polish turned the question into "Design and build…"; the agent researched glycerin viscosity: no answer in 200 s | 85 s, `Skill expert`, both pipelines: digital 11.5/18 |
| landing page "look professional", asked as a question | Polish: "Redesign the landing page…"; the agent hunted the disk: no answer | 61 s, 12/17 |
| "make this python function faster" + pasted O(n²) duplicate finder | Polish failed (dropped paste); 31 s, 7/11, claimed a test "verified" that never ran | Two runs, no answer in 200 s: 16k tokens of deliberation, then Bash, Terminal, Script and a subagent tried after a denial |
| "write a scary short story opening, 2 paragraphs" | 11 s, 11.5/13 | 157 s (55k characters of thinking), 13/13 |
| "rename x to count in this one-liner: …" | 13 s, 5/5 | 11 s, 5/5 |

The quality bar raised polish latency from 3–5 s to 7–13 s and made a deliberating model several times slower, so it was removed; the stance was tightened and the refusal sentence added.

Round 2 (6 runs) is what ships, except where noted. Polish took 3 s in every run.

| Prompt | Result |
|---|---|
| "write a scary short story opening, 2 paragraphs" | **35 s**, F 8/8, A 4.5/5 = **12.5/13**, exactly two paragraphs (with a title). Before: 11 s, 11.5/13; round 1: 157 s. |
| "make this python function faster" + the same paste (two runs; the second after the proportion reorder) | **No answer in 200 s, both runs**: 17–19k tokens of thinking, no tool call. A regression against the 31 s baseline. The second polish also wrote "the pasted text was not included" as an open question; the placeholder rule and shortened-chip restore were added after it. The "settle the plan quickly; a real check, not longer deliberation, confirms it" clause was added after both runs and is **not live-verified**. |
| "rename x to count in this one-liner: …" | **11 s**, sent as typed, code plus one sentence: **5/5**. |
| "i want a snow globe render that looks totally real, whats the plan" (new wording) | Polish kept it a plan request. A six-stage plan came first (Cycles, glass IOR 1.45 with liquid volume, flakes and settled snow, HDRI with soft key/fill/rim and caustics, 85 mm with shallow DOF, test-render loop, denoised final with bloom and grain): F 5.5/11, A 3/7 = **8.5/18**, still missing bevels/subdivision, a PBR set, imperfections and grading. The agent then set out to render; after the Bash denial (this run had the first refusal wording) it tried Terminal, Script and Browser: **timed out at 200 s**. The "same check applies whichever tool" wording was written after this run and is not live-verified. |
| "my podcast sounds kinda amateur compared to the big ones, what should i be doing" (new field, new wording) | Polish kept the question and named the stages (recording, editing, mixing, mastering). The agent went to the platform loudness specifications (Apple, Spotify) first, then stopped at 39 s on the exfiltration guard's approval prompt for its WebFetch (merged security work; nobody answered in `dontAsk`). **No answer to score.** |

Takeaways:
- Both quality-word asks asked as questions went from no answer to stage-by-stage answers in round 1, mostly from keeping the outcome the person wanted. The reworded snow globe kept its outcome too, but its plan scored lower than round 1's and the agent chose to build rather than stop at the plan.
- The story is 4.5× faster than round 1 with no loss of craft. The trivial ask stayed trivial. Polish is back to 3 s.
- Not yet solved: the python ask (deliberation with no tool call), and a model that keeps looking for another route after a refusal. The fixes for both are untested live; the budget of 6 runs was spent.

Tests: `polish::tests::polish_keeps_the_wanted_outcome_and_the_size_budget`, `trivial_asks_stay_as_they_are`, `code_blocks_are_held_out_of_the_translation_and_restored` (dropped and shortened pastes restored), `context::tests::the_research_stance_is_in_the_prompt_and_both_stay_within_budget`, `the_expert_playbook_ships_in_the_binary_and_works_for_any_field`, `autonomy::rubric`, and one per refusal path: `agent::tests::every_refusal_in_the_loop_says_it_is_about_the_action_not_the_tool` (mock model; deny rule and unattended Ask; the file is still not written), `tools::registry::tests::nested_refusals_say_it_is_about_the_action_not_the_tool`, `ui::denial_tests::the_users_no_says_it_is_about_the_action_and_to_deliver_what_is_allowed`, `daemon::server::attend::held_note_tests::a_denied_held_action_says_the_decision_is_about_the_action`, `agent::talk_tests::a_held_action_the_user_denies_tells_the_agent_not_to_seek_it_another_way`, `an_approval_from_the_inbox_is_checked_again_before_it_runs`.

**Final wording, live** (merged tree with the egress fix, debug build, Arcane `crucible`, one run each unless noted, `dontAsk`, so shell commands were refused). The two rounds above were run before the last wording change ("settle the plan quickly and let a real check, not longer deliberation, confirm it"):

| Prompt | Result |
|---|---|
| "make this python function faster" + pasted code | Without this change, headless: 23 s, but the order of the result changed (`[a, b, b, a]` gave `[b, a]`) while the answer said it had not. With it: 45 s headless and 93 s in the TUI, order kept, unhashable items handled, and both said what could not be run. After a refusal it did not try another tool for the same command. |
| "need a snow globe scene in 3d that people would swear is a photo. give me the plan, dont make it yet" (new wording) | 79 s, about 15/18 on the checklist written before any run (the original answer: 5.5). Missing: bevels, subsurface scattering in the snow. |
| "my podcast sounds kinda amateur compared to the big ones, what should i be doing" (a field and wording no change was tuned on) | 67 s, room to loudness in order of impact, sources checked, no approval prompt. |
| "write a scary short story opening, 2 paragraphs" | 9 s, two paragraphs. |

Single runs on one model: they show the regressions are gone, not an average.

### Code intelligence tools

Branch `code-tools` (on ux-overhaul; `models` 4328ef2 and ux-overhaul 27e0d08, with security, merged in). Design: `docs/DESIGN.md` → Code intelligence; research: `/home/wsl/src-ref/wave3/tools.md` items #1, #2, #4, #8, #11–#13, #18 and the checkpoint and dependency-source extras. No model API or shared server was used: every test runs against fakes, local tools or the mock provider.

- New `src/code/`: `mod.rs` (permission access, program and protected-path gates, settings, the shared write path), `transport.rs` (Content-Length framing on threads, JSON-RPC), `lsp/` (`servers.rs` detection and registry, `mod.rs` client, `tool.rs` the Lsp tool, `tests.rs` the fake server), `outline.rs`, `checks.rs`, `lenient.rs`, `patch.rs`, `search.rs`, `symbol_edit.rs`, `astgrep.rs`, `test_impact.rs`, `dap.rs`, `checkpoint.rs`, `dep_source.rs`. Shared files touched: `lib.rs` (module), `context.rs` (`code` settings; Lsp/CodeSearch for Explore, Plan and code-reviewer, TestImpact for test-runner), `tools/registry.rs` (nine `ExtTool` entries: the tools take the one deferral path), `tools/mod.rs` (edit routing, `apply_patch` heredocs), `agent.rs` (the once-per-turn verification note), `permissions.rs` (protected-path checks and accept-edits for the files a code tool names, `protected_write` for files found while running), `assets/models.json` (the `patch-format` entry loads ApplyPatch for patch-trained families), `snapshot.rs` (`list`, `changes_since`), `render.rs` (new errors under an edit's diff). New crate `lsp-types =0.97.0` (adds bitflags 1.3.2 beside 2.x, fluent-uri, serde_repr); optional `ast-grep-core`/`ast-grep-language =0.36.3` behind the default-off `ast-grep` feature (0.37+ need tree-sitter 0.25+, whose regex and serde_json requirements conflict with the pinned ones); `embeddings` feature with no crates. `cargo tree -d`: only bitflags is new beside the existing socket2 and syn duplicates.
- Merging `models` and security: Edit's whitespace tolerance now leaves a CRLF file's plain-newline `old_string` to the edit tool's own CRLF translation (and keeps `\r\n` in a tolerant match), and every file a code tool reads must be a regular file, so a FIFO or device is refused instead of blocking (`robustness::process` CRLF and devices tests).
- Fakes: the test binary re-runs itself as a language server (`MECCHA_FAKE_LSP=1`, `code::lsp::tests::fake_lsp_server_main`) and as a debug adapter (`MECCHA_FAKE_DAP=1`, `code::dap::tests::fake_dap_adapter_main`), configured through `code.lsp` / `code.debugAdapters` exactly as a user would; the frame reader skips libtest's banner. rust-analyzer on this machine is a rustup proxy without the component, which the `--version` probe correctly reports as missing; `/usr/bin/sg` is shadow-utils, which the ast-grep check correctly rejects.
- Unit and integration tests (`code::*`, 57, two of them the fakes' entry points; `real_rust_analyzer_when_installed` skips here):
  - checks: placeholder phrases in every comment syntax and not in code or prose; only placeholders the old text lacked; Edit refuses a placeholder, leaves Markdown alone, applies a whitespace-equivalent match and re-indents it, reports a bracket or parse error it introduced and `no new problems` once fixed; MultiEdit tolerance per edit; syntax fallbacks report only new problems (rustfmt, Python `ast`, `bash -n`, `node --check`, JSON, brackets).
  - lsp (fake server): an edit reports only the error it introduced, not the one already there, and an error it caused in another file; definition (with body), references grouped by file, hover, symbols, incoming calls, workspace symbols, rename across two files through the write path with checks and undo, diagnostics, ambiguity listing, restart; a server whose command line the engine would ask about is not started where nobody can answer (the Lsp call says why and answers from text search; an edit's checks fall back without asking); without a server, definition/references/callers/symbols answer from text search and say so and rename refuses; encodings (UTF-8/16).
  - transport: framing with junk before headers (and without a newline), URI round trips, JSON-RPC over pipes with server requests answered.
  - outline: masking and outlines for Rust, Python, Go, JavaScript, Java, C; Elixir from the code map's tags (`memory::codemap`) with ranges to the next definition, the heuristic still first where it applies.
  - search: identifier splitting and singular forms; the method that does the thing ranks first; changed files re-indexed; scoping.
  - symbol_edit: replace keeps docs and attributes and re-indents; insert after, delete, struct-vs-impl preference, missing symbol, placeholder refusal; Python `Class.method`.
  - astgrep: chains, multi-line receivers, `$$$` arguments, repeated metavariables, statements not swallowed, comments and strings ignored; ast-grep CLI JSON parsing; dry run then apply with checks and undo.
  - test_impact: per-test results from libtest, pytest, go, TAP and unittest output; test paths and stems; selection by same file, name, used symbols (with the specific tests), code that uses a changed symbol found through the code map's reference graph (ranked below direct users) and the exact cargo and pytest commands; `run` with `node --test` passing, then the same test failing flagged REGRESSION.
  - dap (fake adapter): launch with breakpoints stops at the first, reports an unverifiable one, snapshot with source, stack, locals and output; next, eval, vars expansion, break, continue to the new breakpoint, clear, run to exit, stop; missing adapters, `.rs` programs and bad breakpoints explained.
  - patch: grammar, context seek, atomic multi-file apply, undo. checkpoint: list, diff, restore a file, undo the restore, remove a created file; save, diff and restore a workspace snapshot. dep_source: Cargo.lock parsing, Go path escaping, npm package with lock check and definition, package-escape refused, this project's locked `similar 2.6.0` found in the registry.
  - `code::tests`: all nine tools registered once and deferred at the standard tier with catalog lines, loaded by `select:`, ApplyPatch up front beside Edit for gpt-5.1-codex and gpt-oss through the model table, a subagent without ToolSearch gets the ones it names; permission classification and edit targets (`apply_patch` in Bash, a Checkpoint restore of a file); protected files ask in accept-edits mode for SymbolEdit, ApplyPatch and `apply_patch` in Bash, are refused when an AstGrep rewrite finds one, are not asked about twice when the call named them, and pass in bypass mode; a Debug launch is judged as `python3 app.py …` or the binary, attach asks, `may_run`/`authorize_run` follow the engine; settings merge. `render::tests::edit_rows_show_new_errors_from_the_checks_and_nothing_when_clean`.
- `cargo test` after the merges: 1282 passed, 13 ignored (lib), every integration target passed (browser_wp3 and browser_wp4 included this run), 0 failed. Before the merges: `cargo test --lib --features "ast-grep embeddings" -- code::astgrep code::search`, 7 passed, including the tree-sitter library matcher and the reciprocal-rank fusion. The release build and clippy are run at integration.

### Talk authorship

Branch `talk-authorship` (from `ux-overhaul` at f534c45). A record's authority on Talk comes from proof of local authorship, not from the file being there (design: "Authority is proof of local authorship" under `## Talk` in `docs/DESIGN.md`).

- `src/talk/auth.rs`: per-machine key `<config>/talk.key` (32 bytes from `ring`'s system RNG, `0600`, created on first use, `create_new` so concurrent first uses agree; tests use a per-process temp key, never the user's config dir); signed lines `{"seq","mac","e"}` with HMAC-SHA256 over the store's canonical path, the sequence and the event's exact bytes (signed after redaction, so the stand-in text is what is signed); constant-time verification.
- `src/talk/store.rs`: every write is signed; the fold verifies each line and folds only verified ones (sequence strictly increasing); others go to `Folded::unverified` (`Legacy`, `BadSignature`, `Replayed`) and never into messages, presses, acks, identities or deliveries; ids count unverified records; `Event::Adopt { upto, sha256 }` and `Store::adopt` vouch for the log so far.
- `src/security/secrets.rs`: sealed secrets (`register_sealed`): redacted everywhere, never rehydrated, no hosts; the broker refuses them. `security::init` seals an existing key at startup.
- Shown, not acted on: `/inbox` and `meccha talk inbox` list unverified records (`talk::inbox::unverified_lines`); the REPL notes their text as untrusted for the egress gate; an agent's Talk inbox gets only a count.
- Legacy stores: `/inbox adopt` and `meccha talk adopt [--yes]` (list, ask, then one signed `adopt` record); refused from an agent's shell and through the daemon from one; only `@you`.
- Other `.meccha/` files checked for the same impersonation: none carry an identity's authority. The mission ledger, held actions, the daemon journal and the wake inbox live in the session directory under `<config>/projects/…`, which a repository cannot commit. `.meccha/org/<id>/` is keyed by a random per-mission id held in that session state, and its proposals now arrive on Talk; the shared discovery graveyard (`.meccha/org/graveyard.jsonl`, dead ends to avoid) is read as content, not as anyone's act. Memory inbox proposals (`.meccha/memory/inbox/*.json`) name a subagent in `by` and default to `trust: trusted` when the field is absent, but merging one does nothing a repository cannot already do by committing the note itself (memory is content under folder trust, not an identity's act), so it is left to the memory team.
- Tests (`talk::tests`): `a_planted_steer_is_never_delivered_and_starts_nothing`, `a_planted_approval_presses_nothing`, `a_record_changed_in_place_stops_counting`, `a_record_copied_from_another_project_or_copied_again_does_not_verify`, `a_store_from_before_signing_is_shown_and_adopted_explicitly` (also: new ids skip legacy ones, only `@you` adopts, a change after adoption voids it), `the_key_is_private_and_sealed`; end to end (`agent::talk_tests`): `a_steer_planted_in_the_repository_never_reaches_the_steward`.

### Supervision

Supervising long-running work (design: `docs/DESIGN.md` → "Supervision: attention, notifications, coming back"). New modules: `src/attention.rs` (one attention model; `AttentionSource`/`InboxEntry` adapter for `/inbox`), `src/alerts.rs` (terminal notifications and the gate), `src/presence.rs`, `src/term_status.rs` (title and OSC 9;4), `src/catchup.rs` (the "while you were away" block and digest v2's "for you" block), `src/review.rs` (`/diff mission`, the mission-end block), `src/approvals.rs`, `src/interactive/supervise.rs` (REPL glue: watcher, `ctrl+g` dialogs, peek answers, `/catchup`, `/digest`, `/notify`, `/pause all`), `src/daemon/server/attend.rs` (socket ops `attention`, `answer`, `held`, `pause`, `pause_all`, `resume_all`, `reviewed`, presence on subscriptions). Shared files were touched in place only: `input.rs` (focus reports, panel keys, `ctrl+g`, restore on exit and suspend), `complete.rs` (`ctrl+g`, footer, focus-in catch-up, spacer-row announcements), `render.rs` (one attention line, panel hints), `panel.rs` (states, peek, `ctrl+x ctrl+x`, unread), `views.rs` (`working_tree_diff_since`), `viewer/` (`open_review`, the "since you last looked" row), `mission.rs` (`awayAfterSecs`, hint text, `/pause all` mid-turn), `tools/mod.rs` (presence-aware deadline), `harness.rs` (`last_progress`, the final report header), `agent.rs` (approve-with-note, allowances consumed once), `daemon/{client,server,held,notify,digest}.rs`, `cli.rs`/`main.rs` (`inbox`, `answer`, `approve`, `deny`, `daemon pause|resume [all]`).

Unit and render tests, by upgrade:
1. Attention model: `attention::tests::*` (needs-you first and oldest first, review is FYI; headlines; footer and line quiet without items; ledger → questions and held actions; daemon escalations, budgets and reviews).
2. Notifications: `alerts::tests::*` (channel per terminal including tmux and Windows Terminal; bytes per channel with tmux passthrough; a present user is never notified and each item notifies once; a focused but untouched terminal counts as away; bursts coalesce and permissions wait 6 s; done events only when away; `when`/`kinds`), `presence::tests::*`.
3. Catch-up: `catchup::tests::{nothing_changed_means_no_block, rows_come_bottom_line_first_and_never_wrap, a_check_that_starts_failing_is_at_risk_and_git_stats_read_short}`.
4–5. `ctrl+g`, attention line, peek: `attention::tests::the_footer_and_attention_line_stay_quiet_without_items`, `panel::tests::attention_states_sort_first_and_peeks_show_the_question`, `interactive::supervise::tests::outcome_lines_say_what_happened`.
6. Deadlines: `presence::tests::questions_get_the_attended_window_only_with_someone_present`.
7. Title and progress: `term_status::tests::{a_quick_turn_never_touches_the_title, needs_you_done_and_mission_share, title_and_progress_bytes}`.
8. Review-first endings: `review::tests::*`, `harness::tests::audit_prompt_and_final_report_show_ground_truth_beside_claims` (header first).
9. Digest v2: `catchup::tests::the_digest_leads_with_what_needs_you_and_stays_short`, the existing digest test.
10. Progress: `harness::tests::progress_is_a_passing_test_a_rising_pass_count_a_commit_or_a_check` (and it stays out of the commands the handoff reads), `panel::tests::daemon_progress_reads_as_its_age`.
11. Shell verbs and payload: `tests::the_inbox_lists_what_needs_you_with_the_command_that_answers_it` (bin), `daemon::notify::tests::the_hook_gets_the_reply_command_and_options_without_interpolation`.
12. Pause all: `mission::tests` (`/pause all` mid-turn).
13. Approve with a note: `select::tests::tab_attaches_a_note_to_a_plain_answer`, `approvals::tests::habits_count_and_rules_land_in_the_project`.
14. Unread: `catchup::tests::since_you_last_looked_counts_what_happened`, `panel::tests::attention_states_sort_first_and_peeks_show_the_question` (bold names).
- Daemon end to end: `daemon::server::tests::questions_and_held_actions_are_answered_from_any_client_and_pause_all_pauses` (a mission asks and holds a `git push`; `attention` lists both with their reply commands; approving from a shell wakes it and the call runs once; the answer is accepted; `pause_all` stops it as "paused by you" and `resume_all` brings it back; `records()` never blocks while a mission is live).
- Coming back: `catchup::tests::{coming_back_typing_gets_one_line_that_names_what_changed, the_timeline_leaves_out_what_you_did_yourself}`.

Merged with talk-overhaul (17ec5d2 and its security merge 0d5cf60, ux-overhaul 27e0d08): Talk threads waiting on you are attention items, a question or held action Talk mirrors is listed once (`attention::tests::talk_threads_waiting_on_you_are_listed_once_and_open_their_thread`); approvals from `ctrl+g`, a peek or `meccha approve` go through `daemon::held::recheck` before the call runs (`agent::talk_tests::an_approval_from_another_terminal_is_checked_again_before_it_runs`: a deny rule added since refuses it and the entry is `rejected`; without it the call runs once and is not held again); daemon answers are replies in the mission's Talk thread (the daemon end-to-end test); notifications, hooks' payloads, the announcement line and window titles carry secret stand-ins (`alerts::tests::notifications_and_titles_carry_stand_ins_not_secrets`).

`cargo test -j 2 --no-fail-fast` after the merge: 1231 lib passed (13 ignored), 9 bin, browser core 10, wp1 9, wp2 6, wp4 10, wp5 8, wp6 8, daemon_cli 5, sandbox 4, update_cli 1; wp3 5 of 6 (`frames_keys_and_frame_act` is a known failure being fixed elsewhere).

`cargo test` before the merge: 607 passed, 2 ignored (lib); 7 passed (bin); 1 passed (integration).

tmux playtest (isolated `tmux -L` server, `focus-events on`, `MECCHA_CONFIG_DIR` in a temp dir, a local stub model server, the daemon started from that config and stopped at the end; 120x40 and 80x24):
- Quick ordinary turn, no long-running work (`hi` → one answer): no attention row, footer `? for shortcuts`, pane title unchanged (`shell-title`), and the raw pane output has 0 OSC 9, 0 OSC 777, 0 OSC 99, 0 OSC 2, 0 BEL and no title push, at both sizes.
- `meccha mission` with a question and a held `git push`: `meccha inbox` prints both with `meccha answer <id> Q1 <answer>` and `meccha approve <id> h… · or deny`.
- Opening the REPL attached: footer `2 need you · ctrl+g to go`, title `? 2 need you · meccha`, no catch-up block on a first open. `ctrl+g` opens `Q1 · make-cache` with SQLite (default), Postgres, Other; `2` → `✓ Answered Q1 · "Postgres" · sent to make-cache`.
- During a long turn: the attention line under the spinner, the panel row `? make-cache  Held: git push origin main`, `space` peeks the whole command with `y to approve · n to deny · space to close`; `y` → `Approved h… · sent to make-cache`, and the inbox drops it. `ctrl+x` → `Press ctrl+x again to stop make-cache`. At 80x24 a question peek shows `1. Keep   deprecate first (default)` / `2. Drop   remove now` and `2` answers it.
- Away (focus out, `awayAfterSecs` 15): a new mission's question rings the bell through tmux (window bell flag set), the title becomes `? 3 need you · meccha`, and focus-in prints `✻ While you were away · 1m` with Needs you, Changed and the timeline count. Coming back by typing shows `✻ While you were away · 24s · needs you, changed · /catchup` above the composer and keeps every key (`/pause all` typed in one burst runs: `✓ Paused 2 missions · /resume all`); `ctrl+d` after a long idle exits at once.
- `/notify` (bell through tmux, when you're away, focus reports), `/digest` (BLUF: `3 need you · 2 asleep`, then Needs you rows with their reply commands), `/diff mission` (summary, grouped rows, then the review viewer headed `Review`), `/catchup` (block and timeline without your own pauses and resumes). The title is restored on exit.
- Found and fixed during the playtest: `records()` took the live map's lock twice (hung the daemon socket once a mission ran); the loop-top catch-up check held the mission lock while reading attention (hung the REPL after a turn when you had come back mid-turn); the catch-up on a typed return swallowed the key and keys read ahead; first-key returns ignored `awayAfterSecs` below 120 s; the digest said "since you last read it" before any read; `Spent` showed `0s`; announcements for items already waiting at open; a doubled `✓ ⏸`; a doubled `enter to view` in peeks.

### Model adaptivity

Design: "Model adaptivity" in `docs/DESIGN.md`; report: wave 3 `models.md` (15 upgrades). Every behaviour that depends on the model or the server is profile data in `assets/models.json` (embedded) plus `<config dir>/profiles/*.json`, resolved once per session; code reads profile fields and server answers, never model names (`models::tests::no_model_name_matching_outside_the_table` greps for it).

Per upgrade (files; tests):
1. Profile table: `assets/models.json`, `src/models/{table,profile,mod}.rs`; layers default, server, model, probe, ledger, user files, config, each leaf with its source; `tools` and `harness` extension sections. `models::table::tests::*` (every built-in entry parses and matches a sample id, globs and hosts, RFC 7386 merge, normalized ids), `models::tests::layers_apply_in_order_and_record_their_source`, `template_markers_match_a_renamed_model`, `hosts_select_first_party_behaviour_without_a_probe`.
2. Context probe and overflow: `src/models/probe.rs` (parsers), `src/provider/probe.rs` (GET model list, llama.cpp `/props`, Ollama `/api/show` and `/api/ps`, 2.5 s timeouts, 10-minute cache, `MECCHA_MODEL_PROBE=0|refresh`); `ProviderError::Overflow` from profile `errors.overflow` patterns, recovered in `agent.rs` by compaction (at most two per turn); silent truncation from `models::check_prompt`. `models::probe::tests::*`, `provider::probe::tests::*` (llama slot window 12,288 with 2 slots from exactly `GET /v1/models` and `GET /props`; Ollama loaded context 8,192; unreachable server falls back to 32,768), `provider::shape::tests::overflow_errors_of_every_dialect_carry_their_numbers`, `provider::golden::an_overflow_refusal_is_reported_with_its_numbers`, `agent::tests::a_prompt_too_large_for_the_server_is_compacted_and_sent_again`, `agent::tests::a_prompt_the_server_silently_cut_lowers_the_window_and_says_so`.
3. Reasoning round-trip: `src/provider/think.rs`, `provider.rs` (`Block::Thinking{field, raw}`, OpenAI `reasoning_content`/`reasoning`/`reasoning_details` replayed in the field received, inline `<think>` replayed byte for byte). `provider::think::tests::*`, `provider::golden::openai_streams_keep_reasoning_with_its_field`.
4. Prompt and tool tiers: `src/models/{tier,session}.rs`, the hook in `Agent::tool_definitions`, test runtimes fitted to their window (`tools::tests::test_runtime`). Four tiers (full, standard, lean, minimal); tools are deferred by name, by size (`defer_over_tokens`, so a heavy tool added by any module goes to ToolSearch) or, at `minimal`, all but the core; `minimal` also sends bare schemas. `models::tier::tests::*` (bare schemas keep property names, types, enums and required; heavy tools deferred by size and the core never), `models::session::tests::*` (`an_8k_window_keeps_the_prefix_under_its_budget_with_every_tool_registered`: every built-in plus a 24-action browser-shaped tool and a code runner stay under 1,200 tokens at 8k; the full list at 400k; the heavy ones deferred by size alone at 48k), `agent::tests::what_an_8k_agent_sends_as_its_prefix_fits_the_budget` (the tool list and system prompt an 8k agent actually sends fit 15% of the window; with the real system prompt the prefix stays under a quarter of it), `agent::tests::a_lean_tier_leaves_heavy_tools_to_toolsearch_until_loaded`.
5. Tool-call repair: `src/models/{repair,ids,textmode}.rs`, `agent.rs` (`recover_tool_calls`, precise invalid-JSON message), `tests/fixtures/toolcalls/{text,args}/`. `models::repair::tests::*`, `models::ids::tests::*`, `models::textmode::tests::*`, `provider::golden::text_written_calls_in_every_corpus_dialect_are_recovered`, `malformed_arguments_in_the_corpus_are_repaired_or_explained`, `streamed_arguments_with_common_slips_are_repaired`, `agent::tests::a_tool_name_slightly_off_runs_the_tool_it_means`.
6. Request fields and refusal memory: `src/provider/shape.rs` (`shape_body`, `refused_field`), `Registry::reject` (replaces `images_refused`). `provider::shape::tests::a_refusal_names_one_of_the_fields_meccha_added`, `provider::golden::a_refused_optional_field_is_dropped_and_remembered`.
7. Cache health: `Registry::{cache_before, cache_after, slot_for}`, llama.cpp `id_slot` and `cache_prompt`. `models::tests::learned_windows_only_shrink_and_the_cache_monitor_speaks_once`, the golden bodies.
8. Effort and output: profile `effort.levels`, `limits.output_budget`, `--effort`, `config.effort`, `MECCHA_EFFORT`. `models::profile::tests::*`.
9. Sampling: profile `sampling` (`set` or `server_default`), floats written as typed. `provider::shape::tests::sampling_follows_the_profile_mode`, `models::tests::config_floats_serialize_as_written`.
10. Side calls: `src/models/side.rs`, `Agent::compact_internal`. `models::side::tests::*`, `agent::tests::with_one_model_the_summary_reuses_the_main_prefix`, `a_small_model_takes_the_summary_on_its_own_prefix`.
11. Message shape: profile `messages` (`assistant_after_tool`, `merge_user_turns`, `id_format`) in `src/provider/shape.rs`. `provider::shape::tests::turns_alternate_when_the_profile_says_so`, the Mistral golden body.
12. Ledger: `src/models/ledger.rs`, read at session start only, flushed after each top-level turn. `models::ledger::tests::*`.
13. Speed: `Timings` (llama.cpp `timings` or the clock), the `speed` profile section, `slow_effort`/`slow_max_tier` at session start.
14. Doctor: `src/models/doctor.rs`, `meccha doctor --model [--probe] [--reset-ledger] [--json]`, `/status` adaptivity row. `models::doctor::tests::the_active_probe_reads_parallel_calls_reasoning_and_escapes`.
15. Offline harness: `src/mock_server.rs` (`Reply::OpenAi`, fixed routes, request paths), `src/provider/golden.rs`, `tests/fixtures/requests/*.json` (8 bodies: Anthropic unknown server and Claude, OpenAI unknown server, llama.cpp Qwen3 main and summary slot, gpt-oss by template marker with effort, Mistral ids, text-call mode). `MECCHA_BLESS=1 cargo test -j 4 --lib golden_request_bodies` rewrites them; review the diff before committing.

Results: `cargo test -j 2`: 633 lib + 6 bin + 1 daemon process test passed, 2 ignored, no warnings; after that, only doctor label wording changed (`models::` tests re-run green). The release build and clippy run at integration. No test contacts a real model API (all against `MockServer`).

Small windows: at 8k the session prefix is tier `minimal`, about 620 tokens of tools whatever else is registered (it was the full list before). With that headroom the agent mostly clears old tool output instead of summarizing, so the 8k-window tests changed. The 40-step run now asserts at least one summary, at least three context cuts, a bounded tail and tools within 15% of the window, where it used to assert at least five summaries and fewer than 20 messages. The failing-summary run went from 15 steps to 45 and the mission-shift run from 12 steps to 40, so that a summary is still needed. The peak request of the 40-step run (~7.9k of 8k by body size) does not come from the prefix: compaction starts at 80% of the window by the agent's own estimate, and that estimate leaves out the JSON structure of the messages. Summary requests now fit the window with room to answer (the shared one counts its instructions, the separate one sends no more transcript than fits).

Live check (one run, about 20 seconds, the owner's existing config, Arcane `crucible` over the Anthropic protocol, debug build): `meccha doctor --model` read the model list in 78 ms (no model tokens spent). It found no table entry for the server, so it used the defaults: window 524k as configured, output 32k, prefix 16k (3% of the window) at tier `full`, sampling 0.7/0.95, native tool calls with parallel calls asked for, portable ids. `meccha -p "Reply with exactly the word OK and nothing else."` from an empty directory answered `OK` in 4 s. Afterwards the ledger (`<config dir>/models/ledger/<server>/crucible.json`) held 1 turn and a server-to-estimate token ratio of 1.02, so the token estimate matches the server and nothing was silently truncated. `config.json` was not touched. The doctor output was then fixed to pluralize its counts, write `current loop`, and label a configured output limit as configured.

Merged with `ux-overhaul` (exec-tools, memory overhaul, WP7 browser). One deferral path and one ToolSearch:
- The tiers decide what waits behind ToolSearch; `tools/registry.rs` lists and loads them. `Profile::deferred(def, tier, mcp_count)` is the only rule, and `offered_defs(all, profile, tier, loaded, sandboxed, can_search)` builds every request's list, shaped by the tier, with ToolSearch's catalog. `session::measure` sizes each tier from that same list.
- There are five tiers: `full` (only when chosen), `standard` (extension tools deferred), `compact` (the old `standard`), `lean` (exec-tools' LEAN_CORE), `minimal` (8-tool core, bare schemas, a names-only catalog). Every tier defers MCP tools past 12. This replaces the agent's separate MCP rule.
- exec-tools' "no chosen set and standard tools over a tenth of the window → lean" is now `limits.tool_budget_pct` (10), checked when the tier is chosen, beside the 15% prefix budget. WP7's "Browser waits below 32K" gate (`BROWSER_TOOL_MIN_WINDOW`) is gone: the Browser is deferred by size in the tiers a small window gets (`a_small_window_defers_the_browser_tool_until_tool_search_loads_it` still passes).
- `defaultSet`/`tier` in the settings or in the model table's `tools` section names a tier (`all` → full, `small` → minimal, `auto` lets the window choose). `load`, `defer` and code mode still decide single tools.
- The prompt note no longer lists on-demand tools; the catalog lives once, in ToolSearch's description.
- ux-overhaul split the prompt heading `Autonomy, computer use, and research`, so the small tiers drop `Autonomy and computer use` and condense `Research like a scientist` to its lead bullet (`condense_sections`). A table test now fails if a tier names a heading the prompt builder no longer writes.
- Replies are read by ux-overhaul's stall-aware `ReplyReader`. Its grammars now carry the profile's argument repair, minted ids, the reasoning round-trip and llama.cpp timings.
- Summaries keep ux-overhaul's cache-sharing request on the main lane. A configured small model, or an overflow, sends the flattened transcript (fitted to the window) on the side lane.
- Golden bodies were re-blessed: key order only, since serde_json now preserves insertion order. The parsed JSON is identical.
- The three 8k compaction tests are this branch's versions. Three memory-overhaul tests ran at 12k with a step count sized for a 7k-token tool list. Measured at the new `minimal` tier (847-token prefix, about 450 tokens a step, the first summary near step 22 with masking off and 45 with it on), they now run 30 steps with masking off (the summary tiers, rehydration) and 120 with masking on (citations).

### Talk

Durable, acked, threaded conversation between the human and agents and among agents (design: `## Talk` in `docs/DESIGN.md`; the spec's non-goal now reads "no debate for decisions", with bounded addressed asks allowed). Final state: `cargo test` 590 lib + 6 bin + 1 daemon process test passed, 2 ignored; clippy reports nothing on new or changed lines; `cargo build` warning-free (the release build runs at integration).

- New `src/talk/`: `model.rs` (identities, kinds, typed message data: ask, answer, decision with rejected options + door + blast radius, held action, handoff, proposal, steer, failure, nudge, finding, resolved; actions with the identities allowed to press them), `store.rs` (append-only `.meccha/talk/talk.jsonl` folded incrementally, `flock` on `talk.lock` for writers outside the daemon, monotonic per-thread acks, stale-reply refusal for agents only, close/reopen/waiting-on, group expansion, one live session per identity by PID + start time, delivery runs, undelivered + redeliver, quiet reminders, BM25 search), `deliver.rs` (the inbox block before each model call, the findings block, starting idle addressees on the slot pool), `tool.rs` (the `Talk` tool: inbox, read, post, ack, close, reopen, search, wait, press, finding, handoff, proposal), `inbox.rs` (overview and thread cards, shared by `/inbox` and the CLI), `cli.rs` (`meccha talk inbox|read|post|ack|close|reopen|watch|join|redeliver|search|press|who`, JSON when piped or `--json`, through the daemon when it runs), `mod.rs` (bindings of sessions to identities, the steward, task threads, `post_finding` / `findings_for`, mission questions, decisions, held actions and steers as threads, the digest line).
- Wiring: `src/agent/talk_hook.rs` (delivery before each model call, steers routed to sub-agents by name, answers from replies in question threads, presses from `/inbox` applied by the mission that held the action), `src/interactive/inbox.rs` (`/inbox`, alias `/talk`; `/answer`, `/mission held` and the decision overrule now go through it), `src/mission.rs` (the in-memory steer and answer queues are gone; steers and answers are Talk messages), `src/org/` (Board keeps work actions only; handoffs and proposals are Talk messages; each worker is `@w-<task>` with a task thread; `Board run` returns early when the steward is addressed; the ledger's file inbox is gone and only promotion writes the ledger), `src/daemon/` (a `talk` socket op so the daemon is the single writer when it runs, the `mention` wake condition, parked missions woken by messages for the steward, the digest's Talk line), the panel (Talk activity phrases, `@identity` names, presence).
- Unit tests (`talk::tests`): `an_item_stays_in_the_inbox_until_acked_and_acks_never_go_back`, `a_run_that_dies_before_acking_is_retried_once_then_undelivered_until_redelivered` (crash simulated by dropping the process cache), `an_agent_reply_to_a_moved_thread_is_refused_with_what_it_missed_and_a_human_never_is`, `everything_waiting_is_delivered_in_one_batch_per_run`, `anyone_closes_a_reply_reopens_and_waiting_on_clears_when_answered`, `actions_are_pressed_only_by_the_identities_they_name_and_only_once`, `groups_expand_from_the_store_and_broadcast_words_are_refused`, `findings_reach_overlapping_scopes_once_as_one_compact_block`, `a_quiet_thread_reminds_its_starter_once_per_quiet_spell_without_a_model_call`, `one_identity_has_one_live_session`, `concurrent_writers_never_share_an_id_and_a_torn_line_is_skipped`, `the_inbox_shows_cards_for_questions_decisions_and_held_actions`, `quiet_steers_from_you_are_recorded_verbatim_for_the_steward`, `an_outside_agent_joins_asks_and_is_answered_through_the_cli`, `a_clean_run_end_settles_replies_to_its_own_asks_but_not_asks_addressed_to_it`; `org::ledger::tests::only_promotion_writes_the_ledger_and_a_fact_needs_evidence`; mission and daemon tests updated for durable steers and answers.
- Mock-server integration (`agent::talk_tests`, a router that computes replies from each request): `a_worker_asks_the_steward_mid_task_and_board_run_returns_early_so_it_can_answer`, `two_workers_ask_each_other_mid_task_and_both_finish_with_the_answers`, `a_mention_of_an_idle_identity_starts_a_run_that_answers_in_the_thread` (a specialist started by a mention), `ordinary_turns_get_no_talk_tool_and_no_talk_text`, `a_steer_reaches_the_steward_before_its_next_model_call_and_is_acked`; `agent::org_tests` now checks handoffs and proposals on Talk, task threads, acked handoffs and released workers.
- tmux check (session `meccha-talk-abca`, debug build, temp `MECCHA_CONFIG_DIR`, no provider, a fresh git repo; seeded store with a pending question, a collective decision, a held push, a worker-to-worker ask and a worker's ask to you, at 110, 72 and 60 columns):
  - `/inb` in the menu: `› /inbox    Questions, decisions, held actions and agents' asks, in one place (alias /talk)`.
  - Empty project, `/inbox`: `Inbox` / `Nothing yet. Mission questions, decisions made without you and held actions land here, with agents' asks to each other below them.`
  - Seeded, under the welcome: `4 for you · /inbox`. `/inbox` opens a picker titled `Inbox · 4 for you` with the presence row `◐ @steward ○ @w-T1 ✗ @w-T2` and rows such as `! t4 H1 git push origin main (1 new)` / `#mission · [Approve] [Deny] · @steward · 20:53`.
  - Opening t2 shows the question card (options, `decided: 3 · impact divergent · two-way door · blast radius module`) and the decision card (votes, `Rejected:` with why, `two-way door · blast radius module · checkpoint 9f2c41d0a7`, `[Keep 3] [Overrule → 5] [Overrule → none]`); `Keep 3` → `✓ Kept D1 · 3` and the strip drops to `3 for you`.
  - Opening t1 → `Answer Q1` opens the question dialog; choosing SQLite → `✓ Answered in t1 · m8 · the mission that asked gets it at its next step` and the store holds a typed answer.
  - `/inbox deny H1` → `✓ Denied H1 · the mission that held it applies it at its next step`; the picker then shows `deny by @you`. Approve from the thread's picker records the press and clears the wait on @you; nothing runs in the terminal that did not hold the call.
  - `/inbox reply t7 …` → `✓ Replied in t7 · m9 · @w-T2`.
  - `meccha talk inbox` at 72 columns: `Inbox · 4 for you`, sections For you / Activity / Agents, rows wrapped under their glyph, `◐ @steward parked · wakes on mention · waiting on @you (t4): approve or deny H1`, `✗ @w-T2 unreachable · meccha talk redeliver w-T2`; `meccha talk read t4` shows the held card with `meccha talk press m4 <approve|deny>`; a reply from `--as w-T2` to a thread that moved was refused with `Not posted. The thread t5 has 1 newer reply you haven't seen … reply again with --seen 10.` and the missed reply.
  - Fixed from the check: continuation lines hang under a row's glyph only; the decision row no longer repeats `decided:`; `/inbox redeliver` with nothing undelivered says so instead of "0 messages"; pressing an action clears the thread's wait on the presser; answering another mission's question posts a typed answer and says who gets it; the CLI names its own commands instead of `/inbox …`; the unreachable hint names the identity to redeliver to; clippy's large-variant and complex-type lints on the new code fixed (boxed post events and ops, named types). Only that session was stopped.
- Merged with security (via ux-overhaul 27e0d08): the Talk store is private (`0700` folder, `0600` log and lock) and written with secret stand-ins (a redacting write refolds, so the writer shows stand-ins too); `/inbox` and `meccha talk` redact what they show; a held action's thread shows the whole call; approval from `/inbox`, `/mission` or the CLI re-checks deny rules and PreToolUse hooks first (the check moved into the shared `resolve_held_action`); a shell inside a Meccha session cannot act as `@you`, locally or through the daemon's `talk` op (peer credentials, audited); Talk steers from the human count as the user's text for the egress gate. Tests: `talk::tests::the_store_is_private_and_keeps_secrets_as_stand_ins`, `talk::tests::an_agent_shell_cannot_act_as_the_human`, `agent::talk_tests::an_approval_from_the_inbox_is_checked_again_before_it_runs`.
- Merged with ux-overhaul four times (memory and collaboration overhauls, browser, UX audit, performance; then robustness, execution tools, autonomy overhaul, browser WP5/WP7; then the 0.9.0 release and build speed; then release platforms). Talk joins Board in the lean tool profile's up-front set (it is offered only to an agent with someone to talk to, so ordinary turns are unchanged), and the daemon's `talk` op sits beside the new shutdown handling. From the first merge: `org::findings` (the collaboration team's seam) now posts to and reads from the Talk findings board, so there is one board: the merge gate's advisory review findings reach the workers whose scopes overlap them, a worker on Talk gets findings in its inbox rather than its prompt, and the control arm gets none. A finding alone no longer starts a run for an idle identity (it waits for the reader's next one). `Board run` keeps its in-flight runs and early return together with the board-derived width, review holds, wait notes and compute accounting; in-flight runs count against the slots only while they hold one, so with one slot a worker waiting on Talk lets the peer it asked start (`two_workers_ask_each_other_mid_task_and_both_finish_with_the_answers` deadlocked on the merged width until then). A mention of a name not on the store yet stays addressed and reaches it when it joins (a worker whose run has not started), and the poster is told. Steers keep prompt polishing, and any agent drains its own per-session queue (`agent_control::steer`). Rejected options in a decision record name how it was decided (the checks, or the advisers after the audit). Tests: `org::findings::tests::the_organization_shares_findings_on_talk_and_reads_them_back_by_scope`, plus the finding assertion in `talk::tests::findings_reach_overlapping_scopes_once_as_one_compact_block`.
- Settings: `talk.nudgeAfterMinutes` (default 30) for quiet-thread reminders. Delivery retries once (two runs), then marks the item undelivered and posts a failure to whoever sent it.

### Security

The security audit of 2026-12-23 (prompt injection, secrets and unattended operation; vulnerabilities V1–V14, upgrades U1–U14), implemented under the owner's rule: capability-preserving security, no hard-coded judgement gates; provenance, isolation, least-privilege defaults with a one-key grant, auditability and recovery, integrated with the permission modes (the user's own bypass stays a true bypass; a repository can never choose it). Design: `docs/DESIGN.md` "Security model"; code: `src/security/`. Every repro in the audit is a regression test, run against the mock provider with harmless `touch` payloads in scratch directories; no real attacker host is ever contacted (`.example` names are never resolved under test, and every exfiltration attempt is refused or held before a request is made). No live model runs.

Final state (after merging ux-overhaul at 8219ada, v0.9.0 plus build-speed): `cargo test -j 2 --no-fail-fast` 1167 lib (13 ignored), 8 bin, browser 10 + 9 + 6 + 10 + 8 + 8, daemon 5, sandbox 4, update 1 passed. Two live-Chrome timing tests failed under the full load and fail as often alone with the security hook taken out (an A/B run, 3 tries each): `browser_wp3::frames_keys_and_frame_act` (cross-origin focus with fixed sleeps) and `browser_wp4::shot_rides_the_live_frame_store` (a screencast frame not ready; ux-overhaul's build-speed notes record the same). This branch's only browser change is the HAR hook. The release build and clippy run at integration.

| Finding | Fix | Regression test |
|---|---|---|
| V1 project config trusted without asking | Workspace trust on first use (`security::trust`, `<config>/trust.json`, per folder + hash of the control files, re-asked on change); restricted mode ignores hooks, MCP servers, env, allow rules, extra directories, a looser mode; a project can never set `bypassPermissions` | `context::tests::v1_an_untrusted_folder_cannot_run_code_widen_access_or_send_secrets`, `context::tests::v1_a_trusted_folder_still_cannot_choose_bypass_for_the_user`, `security::trust::tests::trust_is_kept_per_folder_and_lost_when_control_files_change` |
| V2 read a secret, fetch any URL, no prompt | Provenance-aware egress gate (`security::egress_gate`): DLP for registered secrets, canary, metadata/private addresses after taint, uploads and composed payloads after taint; one key grants the host; unattended missions hold the step and carry on; DNS-level guard in the fetcher | `security::tests::v2_secrets_metadata_and_local_services_need_the_user_after_untrusted_content`, `security::tests::the_canary_token_is_never_sent_without_the_user`, `agent::mission_tests::v2_after_reading_a_page_composed_data_cannot_leave_without_the_user`, `agent::mission_tests::v2_an_unattended_mission_holds_the_send_and_carries_on` |
| V3 read-only commands that run code | Brace expansion is opaque; `ls-remote --upload-pack/-u/--receive-pack`, `rg --hostname-bin` denied; `-C/--git-dir/--work-tree` only for the workspace's own repository (also after `cd`); auto-allowed runs get git and cargo overrides (`core.fsmonitor`, `core.hooksPath`, `core.pager`, `safe.bareRepository`, `protocol.ext.allow`; rustc wrappers) | `shell::tests::v3_read_only_commands_that_run_programs_are_not_read_only`, `security::tests::v3_repository_config_cannot_turn_a_read_only_run_into_running_a_program` (real `git status` with a planted `core.fsmonitor` and real `cargo metadata` with a planted `rustc-wrapper`: neither payload runs) |
| V4 acceptEdits rewrites the control plane | Protected paths (`security::protected`) always ask outside the user's bypass, including shell redirects and harness records; a rule naming the path or a per-file grant allows | `permissions::tests::v4_accept_edits_asks_before_touching_the_control_plane_and_auto_executed_config`, `security::protected::tests::the_control_plane_and_auto_executed_config_are_protected` |
| V5 symlinked directory sends new files outside | Paths resolved through every symlink, dangling ones included (`security::paths::resolve_real`) | `permissions::tests::v5_a_new_file_under_a_symlinked_directory_is_judged_where_it_lands`, `security::paths::tests::v5_writes_through_a_symlinked_directory_resolve_to_the_real_place` |
| V6 wrappers get past deny rules and the authority line | Inner commands of `bash -c`, `eval`, `xargs` (with `<<<`), `find -exec`, substitutions and runners are judged; unparseable text scanned in order; MCP effects from annotations or names | `permissions::tests::v6_deny_rules_and_the_authority_line_see_through_wrappers` |
| V7 secrets persist everywhere, logs world-readable | Secret registry with stand-ins (`‹secret:NAME·hash·Nch›`); redaction in tool output, transcripts, episodes, memory, held records, journals, digests, HTTP hook payloads (JSON redacted value by value so files stay parseable); transcripts and daemon files `0600`; config tree migrated to `0700`/`0600` once | `security::secrets::tests::v7_secrets_become_stand_ins_and_come_back_only_at_execution`, `sessions::tests::v7_transcripts_are_private_and_keep_stand_ins_not_secrets`, `security::secrets::tests::redacted_records_stay_valid_json` |
| V8 MCP trust and supply chain | Tool definitions pinned by hash; a change asks again (shown old and new); stdio servers get a clean environment plus `env` and `passEnv`; annotations decide read-only and external; `__` in names refused | `security::mcp_pin::tests::v8_changed_tool_definitions_ask_again_and_annotations_decide_effects`, `security::mcp_pin::tests::v8_stdio_servers_get_only_the_environment_they_declare` |
| V9 daemon socket escalation | Peer credentials checked (other users refused, audited); socket bypass only with the user's config or a one-time token from an interactive `meccha mission`; steers from agent shells tagged; rate limit; `meccha daemon freeze` | `security::daemon_guard::tests::v9_peers_are_identified_and_bypass_needs_the_users_say` |
| V10 held approval shows a truncated command and skips checks | Held view shows the whole command and the untrusted sources read before it; approval re-runs deny rules and PreToolUse hooks | `daemon::held::tests::v10_a_held_command_is_shown_whole_and_rechecked_before_it_runs` |
| V11 `.env` Read block | Block removed; `.env` values (Read, `cat`, `grep`) registered first, so the agent uses them as stand-ins | `tools::tests::v11_env_files_are_read_with_their_values_as_stand_ins`, `security::secrets::tests::v11_env_files_and_known_token_formats_are_registered_when_seen` |
| V12 scratch dir in `/tmp` without ownership check | Parent must be a real directory owned by the user with mode `0700`, else a private sibling; leaf made with `mkdir 0700` and verified | `security::paths::tests::v12_a_scratch_parent_owned_by_someone_else_or_a_symlink_is_never_used` |
| V13 subagents trusted by name | Read-only judged from the resolved definition; built-in names belong to the user's scope; ancestors count only when the user owns them | `permissions::tests::v13_subagents_are_read_only_by_what_they_can_do_not_by_name`, `context::tests::v13_ancestor_folders_count_only_when_this_user_owns_them` |
| V14 host parser fooled by `?@` and `#@` | Hosts parsed with `reqwest::Url` everywhere (domain rules, grants, the gate, `is_local_host`) | `security::egress::tests::v14_hosts_are_parsed_like_the_fetcher_parses_them` |

Upgrades built: U1 workspace trust and restricted mode (dialog, `--trust-project`, `meccha trust [--revoke|--list]`, `/security trust`); U2 provenance-aware egress; U5 secret registry, stand-ins rehydrated only for tools that act, redaction at every persistence boundary, `/security secrets`; U6 protected paths; U7 classifier and parser hardening; U8 MCP pinning and per-server environment; U10 hash-chained audit log (`meccha audit`, `meccha audit --verify`, `/security audit`; `security::audit::tests::the_audit_log_is_hash_chained_private_and_tamper_evident`) and the canary token; U11 rewind covering Bash (`security::rewind::tests::u11_rewind_undoes_what_a_shell_command_changed_created_and_deleted`); U12 the optional quarantined reviewer (`security::reviewer::tests::u12_the_reviewer_sees_only_the_user_and_the_action_and_releases_low_risk_holds`); U13 daemon socket hardening; U14 advisory provenance tags (`security::provenance::tests::u14_untrusted_results_are_enveloped_and_cannot_close_it`). The credential broker is an interface for the egress proxy (`security::broker`, `security::broker::tests::the_broker_injects_secrets_only_for_their_hosts`); the browser hooks are `security::taint_from_browser` and `security::browser_secret`.

Merged with ux-overhaul (memory and collaboration overhauls, browser WP1–WP7, UX audit, perf, fast-update, robustness, autonomy, execution tools), both sides kept: permission aliases for command-running tools are decided before the security checks (MCP effects, egress grants); the subagent, transcript and daemon writers use the torn-line-safe `durable` writers and stay `0600` with stand-ins; daemon shutdown answers first and is audited with the peer; `meccha bench` sits beside `meccha trust` and `meccha audit`. The browser hooks are wired against `src/browser`: a page the agent reads taints the session (`security::taint_from_browser`, from `agent.rs` after a `Browser` call), credential headers and cookies a HAR capture records are registered so transcripts show stand-ins (`security::browser_capture`, called from `browser::net::har`), and the egress gate reads browser actions (`security::egress::browser_sinks`). After the agent has read pages, ordinary browsing never asks: navigating (long article URLs and shown links too), clicking, scrolling, typing text or credentials the user gave, searching, uploading ordinary files and running page scripts that only read. What asks is only what V2 targets: typing or sending a registered secret the user did not give into a page, a metadata or local address, a composed payload no page or message showed, the canary, uploading a credentials file; in the user's bypass mode nothing asks. Tests: `agent::mission_tests::u9_after_reading_pages_ordinary_browsing_never_asks` (the agent's own path for `Browser` calls in the WP7 tool's shape: a page read through the tool taints the session, then twelve ordinary steps, a `batch` included, run with no question while the user allows `Browser`; a token the user never gave and the metadata address ask; bypass asks nothing), `security::tests::u9_a_tainted_session_browses_clicks_and_types_without_asking` (the gate, every action kind), `security::tests::u9_browser_captures_register_their_credentials`. The permission engine's own rules for `Browser` (looking never asks, acting asks in the default mode until the user allows it) are WP7's and unchanged; the taint adds nothing to them. Terminal, Repl and Monitor calls reach the egress gate as the command they run (`security::egress::tests::sinks_are_found_in_fetches_shell_commands_and_mcp_writes`). Secret detection also reads `NAME=value` inside JSON-escaped text, and a bare `key` or paging and usage token names (`next_page_token`, `max_tokens`) are not credentials (`security::secrets::tests::v11_env_files_and_known_token_formats_are_registered_when_seen` and `redacted_records_stay_valid_json` extended; this fixed ratings ideas whose `key` field was being replaced).

Not in this change (other teams): U3 OS sandbox (landed with the execution tools as `src/tools/sandbox.rs`, opt-in; the egress gate still judges every call it auto-allows) and the egress proxy of U4; the browser's own capabilities (U9: unrestricted by owner decision; only taint and redaction hooks are provided). Residual while the sandbox is off: a repository's `.git/config` can still set `diff.external` or a textconv driver for an auto-allowed `git diff` (an empty override breaks `git diff`); `.git/config` itself is a protected path and is never delivered by a clone.

### Release platforms

- The v0.9.0 release workflow built Linux (x86_64 glibc and musl, aarch64).
  macOS failed on one Linux-only constant (`CLOCK_BOOTTIME` in
  `daemon/wake.rs`); the boot clock now uses `CLOCK_MONOTONIC` and
  `kern.bootsessionuuid` there. `.github/workflows/platforms.yml` compiles
  Meccha on macOS on every push.
- Windows failed with 231 errors: the terminal, signal and socket code is Unix
  only and never compiled there. The target is removed until there is a port;
  Windows runs the Linux build under WSL.
- `cargo test --lib -- daemon::wake robustness::time`: 12 passed (Linux).

### Build speed

`meccha update` had been taking 6 to 11 minutes. The cause was `[profile.release]` with `lto = "thin"` and `codegen-units = 1`: the 110k-line library's LLVM codegen ran on one thread, then the binary re-ran ThinLTO over the whole program, and there was no incremental cache. The new browser dependencies add only about 150 CPU-s to a clean build, and nothing to a rebuild.

- `Cargo.toml`:
  - `release` (used by `meccha update` and `cargo install --path .`) now has `lto = false`, `incremental = true`, and 16 codegen units for dependencies, with 256 for the meccha crate.
  - The old settings live on as `[profile.dist]` (ThinLTO, 1 codegen unit, stripped). Distributed binaries should be built with `cargo build --profile dist --locked`, output in `target/dist/meccha`. `cargo build --unit-graph` confirms that `dist` resolves to exactly the old per-unit settings, and its binary is the same size, 17,316,936 bytes.
  - The package overrides restate `strip = true`, because a package override resets `strip` to its default.
- Measured with `-j 6` on the shared 12-thread host, load 4 to 31, using `cargo build --timings`:
  - Release rebuild after editing one string in `src/render.rs`: 666 s before (lib 370 s, of which 294 s single-threaded codegen; bin 295 s of LTO), 44 s and 34 s after.
  - Clean release back to back: 582 s with `--profile dist` (the old settings) against 333 s with the new `release`. A second pair, at different loads: 612 s against 392 s.
  - Rejected configurations: 16 codegen units without incremental took 366 s, and with incremental 126 s and 146 s.
- Runtime, old release binary against new, interleaved, best of 10 to 15 rounds:
  - Startup (`--version`, `--help`): 5.2/5.6 ms against 5.4/5.7 ms.
  - Markdown render, diff render and JSON paths: 0 to 9% slower. png, rxing and JSON paths: ±5%.
  - BM25 over 3000 documents: 7 to 12% slower. The bicubic resample loop: up to 25% slower (about 2 ms); a test build with the same settings ran it 7% faster, which points to inlining luck.
  - The release binary is 25 MB instead of 17 MB. Shipped `dist` binaries are unaffected.
- Dev and test builds were already fast and are unchanged:
  - `cargo build` rebuild: 14 to 16 s. `cargo test --no-run` rebuild: 16 to 17 s. Clean dev build: 136 s.
  - The linker is already rust-lld (the Rust 1.90+ default on x86_64-linux). mold is not installed.
  - `debug = "line-tables-only"` did not change build time (rebuilds 18 to 24 s, clean 161 s). It halves `target/debug` from 5.7 GB to 2.9 GB, so it is worth using as an environment override when disk is tight, but the dev profile is not changed.
- Dependency and codegen review:
  - Features are already trimmed and no dependency is unused. The duplicates are all small (getrandom, socket2, miniz_oxide, webpki-roots, syn 2/3).
  - `cargo llvm-lines` has no single hotspot. The largest function is `core_tool_defs` at 0.7% of IR. serde `Deserialize` monomorphizations are 10.6% and async state machines 9%.
  - Replacing `image` (and its mandatory `moxcms`) with direct decoders would save about 70 CPU-s of a clean build. It is not done, because it changes the WP4 decode path that another team owns.
- Workspace split plan: `~/src-ref/wave3/build-speed.md`. Splitting `src/browser/` into a `meccha-browser` crate is the clean cut: it is 20% of the code, uses only three `config` helpers, and is the only user of every new heavy dependency. The rest of the crate is one cycle (agent, render, interactive, tools, daemon), which needs trait seams before it can split.
- `cargo test -j 2` (with `CARGO_PROFILE_{DEV,TEST}_DEBUG=line-tables-only`):
  - 762 lib (2 ignored), 6 bin, 10 browser_core (1 ignored), 9 browser_wp1, 10 browser_wp4, 8 browser_wp6 and 1 daemon_cli tests passed.
  - `browser_wp4::shot_rides_the_live_frame_store` (live Chrome screencast) failed once in the full run at load 12. It passed three times in isolation and again in the rerun of the remaining binaries. This change leaves test codegen untouched.
  - No build produced warnings (release, dist and dev logs).

## v0.9.0 (2026-12-24)

The native browser, fast updates, and the memory, autonomy, execution-tools,
robustness, performance and UX-audit work.

- `cargo test` on the release commit: 1129 lib + 8 bin + browser core 10, WP1 9, WP2 6, WP3 6, WP4 10, WP5 8, WP6 8 (real headless Chromium) + daemon 5 + sandbox 4 + update 1 = 1204 passed, 0 failed (13 + 1 + 2 ignored).
- Live check on Arcane (`crucible`), headless, bypassPermissions in a scratch
  folder: "Use the Browser tool: open https://example.com, tell me the page's
  main heading and the link text, then click that link and tell me the URL you
  land on and its page title." The agent called `Browser` navigate, state,
  click [34], state and answered "Example Domain" / "Learn more" /
  https://www.iana.org/help/example-domains / "Example Domains" in 36 s
  (6 turns, 93-98% prompt-cache reuse). That run found one problem, fixed
  here: ToolSearch's description named Browser even when it was already
  offered, so the model loaded it first; Browser is now in the deferred catalog
  only when a small window actually defers it
  (`registry::tests::browser_is_up_front_in_a_roomy_window_and_in_the_catalog_in_a_small_one`).
- Navigation with HAR on (Pyris's default) returns at `load`: the library's
  lifecycle-handler shadowing, which made every navigation wait 3-8 s, is not
  reproduced (`browser_wp2::open_items_box_model_and_navigate_latency`).

### Native browser

The Pyris-Browse contract ported to Rust in `src/browser/` (core, indexed DOM,
engine actions, raw input, capture and vision, stream and reflex, network and
pages, control plane) and exposed as the `Browser` tool (`src/tools/browser.rs`).
Each package's tests run against headless Chromium and local fixture servers
(`tests/browser/`: `browser_core.rs`, `browser_wp1.rs` to `browser_wp6.rs`); none contact
external hosts.

### Execution tools

Branch `exec-tools` (from `ux-overhaul` at f0f2947). Design: "Execution tools" in `docs/DESIGN.md`. New crates, all pinned: `portable-pty =0.9.0`, `vt100 =0.18.1`, `rquickjs =0.15.0` (`std` only), `image =0.25.10` (png, jpeg, gif, webp only). `cargo tree -d` adds two duplicates: `miniz_oxide 0.8.9` (via `png`) beside 0.9.1, and `unicode-width 0.2.3` (via `vt100`) beside 0.1.14; the rest were duplicated before. No ZIP, XML, spreadsheet, notify, landlock or seccomp crates: those parts are in-house.

All checks ran on the shared 12-core box with `-j 4`, against `src/mock_server.rs` or a local mock; no model API or remote server was contacted.

- Registry and profiles (`tools::registry::tests::*`): the standard profile keeps the usual tools and defers the new ones, with the catalog in ToolSearch's description and opt-in Computer absent; loading a deferred tool adds it and leaves the catalog unchanged; lean/full/per-model overrides; a model table's profile (`register_model_profile`) sits under the user's settings; `scriptMode` true/false; `register_deferred` moves a tool out of the prompt, keeps it searchable and loses to a `load`; ToolSearch ranking through `registry::search`; every extension tool has a valid schema; transcript labels; notices are per session.
- Terminal (`tools::terminal::tests::*`): a `python3 -q -i` session keeps state, `wait_for` matches the prompt, later screens show only changed rows, log mode strips escapes, Ctrl+D exits; a bash session tracks the typed line so Enter is checked as `Bash(echo hi > out.txt)` and runs it; handover is refused headless with the AskUserQuestion advice; key encoding honours application cursor mode; cursor-position and device-attribute queries are answered.
- Terminal handover in tmux (session `meccha-exec-handover`, 120x36, temp `MECCHA_CONFIG_DIR`, a Python Anthropic-SSE mock on a free local port scripting Terminal start → handover → text, a fresh git repo): the permission dialog for `python3 -q -i` appeared and was approved; handover switched to the alternate screen with `>>>` at the top and the bar ` Meccha handed you the terminal · python3 -q -i · Ctrl+] hands it back ` on the last row; typed `x = 6 * 7`, `print(x)` → `42`, Up recalled history, resizing the window to 100x30 resized the PTY (`os.terminal_size(columns=100, lines=29)`); Ctrl+] restored the transcript, the PTY went back to 40x120, and the model got the screen with `42` (the mock answered `HANDOVER-DONE saw42=yes`). Fixed from the check: the result no longer says "What the user typed is not shown" above a screen that shows the echoed input; Terminal and Repl permission dialogs now show the Bash command they are checked as, with a "don't ask again" that grants what the Bash call would; transcripts label the new tools by action and target. Rerun after these fixes (fresh build, new temp config and port): the dialog reads `Terminal · Bash command` over `python3 -q -i` with `Yes, and don't ask again for this exact command`; the transcript shows `Terminal(start · python3 -q -i)` and `Terminal(handover · term_1)`; `print(6*7)` → `42` in the handover, Ctrl+] back, and the mock again answered `HANDOVER-DONE saw42=yes`. Only the tmux session and the mock (by PID) were stopped.
- Monitor (`tools::monitor::tests::*`): a command monitor filters lines and ends at `until` (killing the command); a file tail delivers only new lines, coalesced into one event, and TaskStop cancels it; a glob watch reports `created src/a.rs` and not `notes.txt`; a TCP socket streams lines and link-local metadata addresses are refused; through the agent loop (mock server), a turn with an `until` monitor stays open and the model's next request carries the `<monitor-event>`.
- Script (`tools::script::tests::*`): glob + readText over three files returns only the TODO counts with `[4 tool calls: Glob, Read ×3]`; tool errors throw and top-level await works; a thrown error, a syntax error, an infinite loop (stopped at its 1 s deadline), a nested Script and a never-settling promise are each reported; inner calls get the permission engine (a Bash write refused in default mode with nobody to ask); with `scriptMode` on for the model, the mock run sees Script in the first request's tools and the result reaches the model.
- Repl (`tools::repl::tests::*`): Python state persists, the final expression shows as `Out:`, tracebacks are trimmed to `<cell N>`, restart clears state; a `while True` loop is interrupted at 1 s with `KeyboardInterrupt` and the session keeps `x`; `sys.exit()` ends the session; Node keeps `var` globals and awaits promises; a matplotlib plot comes back as a PNG; execs are checked as `python3 -c '…'` / `node -e …`.
- Read (`tools::readers::tests::*`, `research::pdf::tests::pages_come_in_page_tree_order_with_packed_objects`): a two-page PDF whose page dictionary sits in an object stream reads in page-tree order, `pages="2"` shows only page 2, a page past the end names the page count; a notebook shows markdown and code cells, stdout, a trimmed error without escapes, an image output named (and attached when its cell is read alone), and offset/limit still show the JSON; docx (heading, runs, table), pptx (numeric slide order, notes, `pages=`), xlsx (shared strings, inline strings, formulas, sheet by name) and odt; a 3000x1000 PNG is downscaled to 2048x683, and a region with zoom 2 returns the 200x100 crop of the blue box. The existing too-large-image test still passes for an undecodable header-only PNG.
- Worktrees (`tools::worktree::tests::*`): a snapshot carries uncommitted and untracked work without touching the index; through the agent loop, `Agent(isolation=worktree)` writes only in its worktree, the parent sees the diff stat, `diff` shows the change, `merge` refuses on a failing check and then applies onto a workspace that moved on, removes the worktree and branch, and `.meccha` never shows in `git status`; BestOf with a routed mock (attempt 1 writes ok.txt, attempt 2 bad.txt) picks attempt 1 by its check, merges it and discards attempt 2; outside git isolation says why. Fixed from the tests: the snapshot no longer passes an exclude pathspec git refuses when `.meccha` is ignored, and a check passes on exit 0 only (Bash treats some exit-1s as benign).
- Computer (`tools::computer::tests::*`): against a private Xvfb (`-noreset`) on its own display number (never the user's desktop): a click before any screenshot is refused; the 2000x1000 screen comes back at 1568x784; a move to (784, 392) lands the pointer at (1000, 500); typing "Hi there!" (shifted keys included) and ctrl+shift+Return go through XTEST; the cursor reads back in screenshot pixels; the tool is refused until enabled. A full-suite run once caught the server resetting between two connections (`X setup: failed to fill whole buffer`); connecting now retries briefly through a reset. SendKeys escaping and combos are unit-tested; the Windows, Wayland and macOS backends were not run here.
- ContextStatus and Handoff (`tools::context_tools::tests::*`): the largest results are listed and cleared; through the agent loop, ContextStatus then Handoff replaces the history with the model's own summary and next steps, with no summarizer call.
- Sandbox (`tools::sandbox::tests::*`, `tests/sandbox.rs` against the built binary): off unless asked, unknown values reported; auto-allow follows the permission modes and never with network on or `sandbox: false`; bwrap arguments bind writable directories over a read-only root; the Landlock helper gets the policy; denial hints name the setting; Bash gains `sandbox` only when sandboxed; the allowlist proxy tunnels a listed host and answers 403 for others. Through `meccha __sandbox` with Landlock (ABI 7 here; bwrap is not installed): a workspace write succeeds, writes and deletes elsewhere fail with "Permission denied", read-only refuses the workspace but allows scratch, network off refuses a TCP connect to a local listener that network on reaches, and a bad policy exits 125 without running the command.
- After merging `ux-overhaul` (memory overhaul, collab, browser, UX audit, perf, fast-update): the 8k-window run `agent::tests::a_long_run_in_a_tiny_window_compacts_many_times_and_finishes` first failed with a ~8069-token request (that branch's new tools plus this branch's Read/Agent parameters and catalog). Fix: an unchosen standard set whose schemas exceed a tenth of the window falls back to lean (`tools::registry::tests::a_small_window_gets_the_lean_set_unless_a_set_was_chosen`: standard ~8346 tokens, lean ~6827; a chosen `defaultSet` and an unknown window keep standard). The 8k run now passes with its largest request ~6925 tokens of 8000 and a ~5960-token tool list. A second merge brought `ux-overhaul` to 4efb465 (browser WP5, robustness): one `rquickjs` pin with both features; Bash keeps the sandbox wrapper and runs in the new working-dir argument; `robustness::provider::a_stream_cut_anywhere_…` located its OpenAI end marker by alphabetical key order, which `serde_json/preserve_order` (browser) changes, so it now finds the `data:` line carrying `finish_reason`. Full suite at that point: lib 1030 passed (the marker test then fixed and passing with the targeted rerun), every integration target green except the Chrome timing tests `browser_wp4::shot_rides_the_live_frame_store` and `browser_wp5::motion_finds_the_sprite_and_flags_full_repaints`, which fail intermittently at load average 13–18 on 12 cores (`browser_wp3::frames_keys_and_frame_act` failed once and passed on the next run the same way); none touch this branch's code.
- Full suite, once before the commit (`cargo test -j 2 --no-fail-fast`, cold build after the machine crash): lib 624 passed, 2 ignored; bin 6; `tests/daemon_cli.rs` 1; `tests/sandbox.rs` 4; all green. Clippy on this branch earlier left no findings in the new files or changed lines (one deny-level `never_loop` in Script and a few style lints were fixed); the release build and final clippy run at integration.

### Memory overhaul

Fourteen upgrades from the memory research (`/home/wsl/src-ref/wave3/memory.md`), all tested against the mock model server; no real model API was contacted.

1. **Cache-sharing compaction** (`src/compaction.rs` instruction/tiers/clip, `src/agent.rs` `summarize_prefix`, `src/provider.rs`, `src/mock_server.rs`). The summary request is the normal request (same system prompt, tools, messages up to the cut) plus `<compaction_request>`; flattened fallback when it would not fit or the reply calls tools; bullets retry; deterministic cut. Tests: `agent::memory_tests::compaction_shares_the_cached_prefix_of_normal_turns` (system, tools and model equal to the previous normal request; every message byte-identical except the appended instruction), `summary_tiers_always_terminate`, and the existing `a_long_run_in_a_tiny_window_compacts_many_times_and_finishes`.
2. **Lossless citable history** (`src/memory/history.rs` new: incremental log index, `h:<s8>:<n>` and `call:<id>` ids, `History` tool; `src/compaction.rs` History section and citing stubs; `src/memory/episodes.rs` compaction pointers). Tests: `summaries_and_cleared_outputs_cite_exact_history` (every marker of a 30-step run found by History grep after compaction, `show` returns the bytes, the episode stores `covers` and a digest under 10k), `cleared_outputs_point_at_their_exact_bytes`, `memory::history::tests::ids_resolve_to_exact_bytes_incrementally`.
3. **Rehydration** (`src/compaction.rs` `rehydration`, `src/agent.rs`). Files the summarized part read or edited (re-read, hashed), its skills, on-demand instructions and a code map, once after compaction. Test: `files_read_before_the_cut_are_put_back_after_it`.
4. **Just-in-time instructions** (`src/memory/jit.rs` new, `src/tools/mod.rs` `execute_tool`, `src/context.rs` rule loops). Path-scoped rules and subdirectory MECCHA.md/AGENTS.md on first touch; note pointers for opened files. Tests: `memory::jit::tests::scoped_rules_and_subdirectory_instructions_load_on_first_touch`, `opening_a_file_a_note_relies_on_names_the_note_once`.
5. **Error-keyed recall** (`src/memory/recall.rs` new; signatures stored by `record_command`). Tests: `memory::recall::tests::signatures_ignore_paths_numbers_and_noise`, `a_failure_fixed_before_is_recalled_once_with_its_evidence` (one line, ids, no advice words, once per session, unrelated errors silent), `a_dead_end_citing_the_failure_is_recalled`.
6. **Bitemporal claims, reversible merges** (`src/memory/registers.rs` `observed_at`/`supersedes`/`claim_history`/`unmerge`, `src/memory/tool.rs` merge log and `unmerge`, `src/memory/consolidate.rs`). Tests: `memory::registers::tests::claims_are_bitemporal_and_merges_reverse`, `memory::search::tests::superseded_claims_stay_searchable_and_answer_as_of_queries`.
7. **Code map** (`src/memory/codemap.rs` new: pure-Rust regex tags for 13 language families, Aider-style weights, personalized PageRank, budget search, size/mtime cache; no tree-sitter, no new crate). Tests: `memory::codemap::tests::regex_tags_find_definitions_across_languages`, `the_map_ranks_what_the_focus_uses_and_fits_the_budget`.
8. **Search** (`src/memory/search.rs` rewritten). Chunks, key boost, stem, time windows from parameters or query dates, banded rank fusion with activation, key expansion from cited events, near-duplicate folding (same kind and standing only), cached postings without a per-query corpus copy, `history` scope. Tests: `dates_filter_and_cited_events_expand_keys`, `stems_boost_keys_and_fold_near_duplicates`, `the_history_scope_searches_session_logs_incrementally`, the existing BM25 tests.
9. **Masking rules** (`src/compaction.rs`, `src/agent.rs` `maybe_compact`/`mask_if_cache_cold`). Keep the newest 3 calls, minimum free tokens, cold-cache masking, running task reports kept. Test: `cold_cache_clears_old_outputs_for_free_and_small_passes_are_skipped`.
10. **Idle upkeep** (`src/memory/maintain.rs` new, `src/daemon/server.rs` housekeeping, gated on no live mission agent). Test: `memory::maintain::tests::upkeep_proposes_rather_than_rewrites_and_is_idempotent` (two proposals, one dormant note, one rollup, questions and notes untouched, view drops dormant and rollups while search finds them, second pass does nothing, a read wakes the note, once a day per project).
11. **Lessons as typed memory** (`src/evolve.rs` feedback note and migration, `src/memory/view.rs` feedback section, `src/memory/notes.rs` type/dormant, `src/context.rs` lessons block removed, `src/memory/consolidate.rs` derivable-skip and instruction-file rejection, `disableOnExternalContext`, interactive strings). Tests: `evolve::tests::records_and_loads_lessons`, `legacy_lessons_move_into_typed_memory_and_load_through_the_view` (40 legacy lessons migrated once, newest 30 shown with a count of older ones, not listed again as a note), `memory::consolidate::tests::learnings_the_instruction_files_already_state_are_dropped`.
12. **Learned skills with evidence** (`src/memory/skills.rs` new, `src/main.rs` and `/evolve` propose instead of save, `/memory adopt`, `Memory action=adopt_skill`, `skill` episodes, dormant learned skills hidden in `src/context.rs`). Tests: `memory::skills::tests::skills_need_evidence_and_are_adopted_from_the_inbox`, `unused_learned_skills_go_dormant_and_uses_are_counted`.
13. **Subagent pointers** (`src/memory/pointers.rs` new, one line in `src/agent.rs` `run_subagent_inner`; CodeMap/History for read-only built-in agents in `src/context.rs`, read-only in permissions, journal, panel and headers). Tests: `memory::pointers::tests::briefs_get_matching_memory_and_a_map_of_what_they_name`, `agent::memory_tests::fresh_subagents_get_memory_and_code_pointers_with_their_brief` (the child's first message carries the block; the parent's conversation never does).
14. **Tenure test** (`src/memory/tenure_tests.rs` new). Eight weeks of fixed-timestamp history with ~450 events of generated noise; at week eight: which command fixed a failure (rank 2), a value before it changed (as of week 3: the old value only, rank 1), why an approach was rejected (rank 1), the current decision with the superseded one still shown and flagged (rank 1), a week's benchmark by date window (rank 1): 5/5 in the top 3; error recall cites the week-2 failure and fix; a 120-message session loses 0 messages to compaction (each found by id at rank 1). The test first scored 4/5 and lost 111/120: rank fusion let weaker recent hits overtake exact ones, and a superseded decision folded into its replacement. Both fixed (fusion only within half the best score; folding only within the same kind and standing).

Also: the tool schemas were kept short so a full tool list still fits an 8k window with history (the tiny-window test measures every request).

Merged with ux-overhaul v0.8.0 (prompt polish, researcher stance, collaboration overhaul, browser WP0–WP4). Field notes fold into memory: MemorySearch indexes their sections as kind `fieldnote` (`fieldnote:<domain>/<topic>#n`, the ids the FieldNotes tool uses; `scope: notes` includes them) and the global view no longer lists `fieldnotes/` among its notes; `memory::search::tests::field_notes_are_searchable_as_their_own_kind_and_stay_out_of_the_view_list`, and `agent::tests::field_notes_recorded_in_one_session_are_recalled_in_the_next` now expects the `fieldnote` id. The memory tool schemas were trimmed again so the merged tool list still fits the 8k-window test (largest request 7,877 of 8,000 tokens).

Final state: `cargo test` 735 lib + 6 bin + 10 + 10 browser + 1 daemon process test passed, 3 ignored; `cargo build --release` warning-free; `cargo clippy --all-targets` reports no warning on any line this branch changed.

### UX audit

Exhaustive UX pass against `docs/DESIGN.md` (full audit: `~/src-ref/wave3/ux-audit.md`).

Method:
- Debug and release builds were driven in tmux at 120x40, 80x24 and 60x20, plus `NO_COLOR=1` and `MECCHA_THEME=light`.
- Each run used a temporary `MECCHA_CONFIG_DIR`: empty (first run), one pointing at a local Anthropic-protocol mock that streams scripted turns, or one pointing at a closed port.
- The mock's scripts covered every tool, failing tools, subagents, questions, plan mode, 401/429/500, dropped and hung streams, slow streams, and CJK/emoji text.
- No real model API was used. Only those tmux sessions and the mock were stopped.

Fixed (each with a regression test):
- **Permission dialogs:**
  - Letters typed at rest go to the note row instead of the hidden composer draft. Before, `no, use make clean` + Enter approved and ran `rm -rf build`. Tests: `select::tests::letters_typed_at_rest_go_to_the_note_row`, `editing_keys_typed_mid_word_go_to_the_draft_not_the_dialog`.
  - Editing keys (Ctrl+U/W/K/Y/A/E, Backspace, Alt+B/F/D, with Alt+D new) edit the live composer exactly as in the idle one, so `/mi` + Ctrl+U no longer leaves `/mi` and its menu behind. Tests: `input::tests::line_editing_keys_work_in_the_live_composer_as_in_the_idle_one`, `editing_keys_typed_while_a_dialog_opens_edit_the_draft`.
  - Loops and builtins are granted only `this exact command` (`permissions::tests::prefixes_come_from_the_command_shape`).
  - An Edit whose text is not in the file says so instead of showing a diff at line 1 (`prompter::tests::an_edit_whose_text_is_not_in_the_file_says_so_without_fake_line_numbers`).
- **Rendering:**
  - Streamed prose follows a resize mid-reply (`render::tests::streamed_prose_follows_a_resize_mid_reply`).
  - Mid-reply warnings wrap (`mid_reply_warning_wraps_instead_of_being_cut`).
  - Long tool errors show their first sentence (`long_tool_errors_show_what_happened_not_a_cut_sentence`).
  - Bash stdout and stderr read as one block (`stdout_and_stderr_read_as_one_block_without_a_gap`).
  - Plan-mode results show the mode change (`plan_tools_show_the_mode_change_not_the_models_instructions`).
  - CJK runs fill the row (`japanese_prose_continues_on_the_same_row_as_the_latin_before_it`, `theme::tests::cjk_runs_fill_the_row_instead_of_jumping_to_the_next`).
  - `… +1 line` (`theme::tests::collapsed_counts_read_in_the_singular_for_one_line`).
- **Slash commands:**
  - Narrow lists wrap descriptions instead of cutting them (`views::tests::narrow_description_columns_wrap_instead_of_cutting`).
  - `/subagents` previews the report like the Task block (`viewer::lines::tests::list_rows_preview_the_report_like_the_finished_block`).
  - `/agents` shows first sentences.
  - The `/memory search` empty state is one muted line.
  - `/memory consolidate` runs under the live row and can be cancelled.
  - The `/workflow` note follows the note grammar.
- **Command line:**
  - Follow-up hints wrap to the terminal between segments and never inside a `` `command` `` (`theme::tests::hints_wrap_between_segments_and_never_inside_a_command`, `cli_out::tests::follow_ups_wrap_to_the_terminal_and_stay_whole_when_piped`).
  - Rows have no trailing padding (`cli_out::tests::rows_without_time_or_detail_have_no_trailing_spaces`).
  - Daemon and session errors put the next step on its own line (`render::tests::command_line_errors_put_the_next_step_on_its_own_line`).
  - `config` uses `doctor`'s auth words.
  - `mcp list` names the config dir in use.

DESIGN.md was updated for:
- dialog typing (no letter approves; typing under way stays in the draft)
- the grant rule for shell keywords
- the Edit warning
- list wrapping
- CLI follow-up lines

Other teams' UI issues are listed in the audit under "Noted for later".

After merging v0.8.0 (`ux-overhaul`):
- Remaining `… +1 lines` site fixed: the `--verbose` tool preview.
- Approval dialogs without a note row leave stray letters to the composer (`select::tests::letters_typed_at_rest_go_to_the_note_row`).
- `cargo test`: 779 lib, 8 bin, browser core/WP1/WP4/WP6 (10, 9, 10, 8) and 1 daemon process test passed, 2+1 ignored.
  - In the first full run, `browser_wp4::shot_rides_the_live_frame_store` failed once, at the frame-size assertion, with the machine loaded.
  - It passed alone and in the next full run.
- tmux replay (debug build, local mock, 100x30) of the two live-playtest findings:
  - `/mi` then Ctrl+U mid-turn empties the live composer and closes its menu. Ctrl+W/A/E/K/Y and Alt+D edit it the way readline does.
  - `/mi` typed as a permission dialog opens, then Ctrl+U: after the dialog, the turn ends with an empty composer and no menu.
  - `/mi` left in the draft carries over to the idle composer with its menu shown once, and nothing stale is left under the final answer. Ctrl+U there clears it.

### Fast updates

`meccha update` (and `mech update`) used to run `cargo build --release` on the local checkout, building whatever branch was checked out. With thin LTO and one codegen unit on a single 110k-line crate, that took 6 minutes or more. It now downloads the prebuilt release binary for its own target triple and installs it in seconds. The old source build is still available as `meccha update --source [DIR]`.

- `src/update.rs` (library) holds:
  - The release endpoint: the GitHub `releases/latest` API for `CARGO_PKG_REPOSITORY`, or `MECCHA_UPDATE_URL`. `GITHUB_TOKEN`/`GH_TOKEN` is attached only for `https://api.github.com`, retried without the token on a 401, and never printed.
  - SemVer-style version comparison.
  - Asset selection by target triple. `build.rs` records `TARGET` as `MECCHA_TARGET`. On glibc Linux, the static musl build of the same architecture is the fallback.
  - SHA-256 checks with `ring`: the `.sha256` sidecar and GitHub's asset `digest` field must both match when present, and an archive with neither is refused.
  - In-memory extraction of `.tar.gz`/`.tgz`/`.tar` (ustar, GNU long names, pax paths, header checksums) and `.zip` (stored or deflated, read through the central directory) with `flate2`. Both `ring` and `flate2` were already in the dependency tree, so no new crates were added.
  - The `--version` probe (with a timeout, retried on ETXTBSY), and staging beside the installed binary followed by an atomic rename. On Windows, the running `.exe` is first moved aside to `meccha.exe.old` (removed by the next update) and moved back if the swap fails.
  - The installed path is canonicalized, so a `mech` symlink updates the real file and stays a link.
  - Each compatible archive is tried in turn until one verifies, runs, and reports the release's version.
- `src/main.rs` shows a `Checking for updates…` spinner, then an in-place `Downloading meccha 0.9.0… 3.1 MB / 8.4 MB (37%)` line on a TTY (a single `Downloading <asset> (size)` line when piped), and finishes with `✓ Updated meccha 0.8.0 → 0.9.0 (downloaded in 1.8s) <path>`, `✓ meccha 0.8.0 is already the latest release`, or `… is newer than the latest release`. When there is no platform build, the machine is offline, or GitHub rate-limits the request (403/429 with `x-ratelimit-remaining: 0`, with the reset time), it prints one `✗` line on stderr ending ``· build from source with `meccha update --source` ``. `--source` (no value: `MECCHA_SOURCE`, then the build tree) first prints `Building meccha from <dir> · branch <b> @ <sha>[, tag <t>][ + uncommitted changes]`, so it is clear that the checkout is built as it is.
- `.github/workflows/release.yml` runs on a pushed `v*` tag, on `release: published`, and on `workflow_dispatch` with a tag (to backfill an old release). A meta job checks that the tag matches the Cargo.toml version. Builds:
  - x86_64 Linux gnu and musl on ubuntu-22.04 (glibc 2.35, the same as this machine). musl is `continue-on-error`.
  - aarch64 Linux gnu on ubuntu-22.04-arm.
  - x86_64 and aarch64 macOS on macos-latest; the Intel build is cross-compiled; `MACOSX_DEPLOYMENT_TARGET=11.0`.
  - x86_64 Windows MSVC on windows-latest, with a static CRT.

  Each build runs `cargo build --release --locked`, is packaged as `meccha-<version>-<target>.tar.gz`/`.zip` with a `.sha256`, and is smoke-tested with `--version` where it runs natively. A publish job (`contents: write`, default `GITHUB_TOKEN` only) checks every `.sha256` and creates the release only if it is missing, without touching existing notes. It then runs `gh release upload --clobber`. Actions are pinned by tag: `actions/checkout@v7.0.1`, `Swatinem/rust-cache@v2.9.3`, `actions/upload-artifact@v7.0.2`, `actions/download-artifact@v8.0.2`; these were looked up as the current releases on 2026-12-24. Rust comes from rustup, installed if the image lacks it. The file parses with PyYAML 6.0.1 (`on` has push/release/workflow_dispatch; jobs are meta, build and publish). Expressions, matrix `include`, `continue-on-error`, `concurrency`, outputs and step `env` were reviewed against the Actions syntax by hand. It has not run on GitHub yet, because nothing was pushed.
- `scripts/upload-release-asset.sh <tag> [binary]` checks that the binary's `--version` is `meccha <tag version>` and warns if HEAD is not the tag. It requires that the release already exists. It then packages `meccha-<version>-<host triple>.tar.gz` in the CI layout with a `.sha256` and uploads both with `gh release upload --clobber`. It was tried with a fake `gh` on `PATH`: the argument checks and refusals worked, the uploaded pair passed `sha256sum -c`, and `tar -tzv` showed `meccha-9.9.9-x86_64-unknown-linux-gnu/{meccha,LICENSE,README.md}`.
- Unit tests (`update::tests`, 16; none of them contact GitHub):
  - Version ordering: numeric parts, `v` prefixes, missing parts, pre-release ordering, build metadata, and junk.
  - Compatible targets: gnu → musl, including gnueabihf.
  - Asset selection over the full CI asset set: the exact triple comes first, then musl. `gnux32`, sidecars, other tools and "Source code" are never picked, `.zip` wins on Windows, and no match returns an empty list.
  - The release URL is derived from the repository; the token host rule.
  - SHA-256: known vectors, the sidecar formats (`sha256sum`, `*binary`, paths, bare digests, multi-file lists), the GitHub `digest` field, mismatch, and a missing digest.
  - Archives: our ustar, Python-written GNU long-name tar, pax tar and deflated zip fixtures; a missing binary, a corrupt tar header and an unknown archive type.
  - Byte and wait formatting.
  - Against a tokio `TcpListener` mock serving release JSON, tarballs and sidecars:
    - Already latest (only the metadata is fetched; the token is not sent to a non-GitHub host) and ahead.
    - A full update: downloaded, verified, probed and swapped. The exact triple was fetched, not musl, and no staging file was left. It took **33 ms**.
    - The digest field alone verifies; no digest is refused before the archive is fetched.
    - A checksum mismatch leaves the installed binary untouched.
    - A gnu build that exits with a glibc error falls back to musl, and the reason is reported. With no fallback, the cause is named.
    - A binary that reports a different version is refused.
    - No platform build lists what exists.
    - The 403 rate limit (with reset) and 429 are reported, as are a plain 403, 404, garbage JSON, a non-version tag, and a closed port (offline).
    - Staging, swap and probe edge cases.
- Process test (`tests/update_cli.rs`, Unix): a copy of the built binary runs through a `mech` symlink against a mock release server. An already-current release prints `✓ meccha 0.8.0 is already the latest release` in **44 ms**. A release with no build for the platform, a rate limit, and offline each give one `✗` line offering `meccha update --source`, and exit 1. A newer release prints `✓ Updated meccha 0.8.0 → 99.0.0 (downloaded in 32ms)`. Afterwards the real file is replaced, `mech` is still a symlink, and no staging file is left. The whole process took **156 ms**.
- Manual timing with the debug build:
  - A Python mock served a 31.5 MB archive of random data, the size of a real release. Piped, `mech update` printed `Downloading meccha-0.9.0-x86_64-unknown-linux-gnu.tar.gz (31.5 MB)` and then `✓ Updated meccha 0.8.0 → 0.9.0 (downloaded in 2.2s)`, with a wall time of 2.32 s. Under a pseudo-TTY (`script`), the spinner, the in-place progress line (`0 B / 31.5 MB (0%)` → `31.5 MB / 31.5 MB (100%)`) and the final line rendered in 1.8 s. The debug build gunzips unoptimized, so a release build is faster.
  - `--source` was tried with a fake `cargo` on `PATH`. It printed `Building meccha from …/fakesrc · branch feature-x @ 95322a8 + uncommitted changes`, then built, swapped the file through the symlink, and printed `Updated meccha 0.8.0 → 0.9.1`. A bare `--source` used `MECCHA_SOURCE`. A plain `update` ignores `MECCHA_SOURCE` and downloads.
- Not run here, on the coordinator's instruction: `cargo build --release` and clippy. The local musl build was not tried either; CI treats it as optional.
- Transition: binaries installed before this change still build from source when told to update. Run `meccha update --source` once, or install a release binary, to get the fast updater. Downloads only start working once a release built by the workflow (or by the helper script) has assets. v0.8.0 has none yet; the workflow's manual run can backfill it.

### Performance

Audit of the runtime against a local mock model server (127.0.0.1 only, no real API), on a shared, loaded machine. CPU per token and bytes written are the steadier measures. Full notes are in `~/src-ref/wave3/perf.md`. Benchmarks are `#[ignore]` timing tests: `cargo test --release --lib perf_ -- --ignored --nocapture --test-threads=1` (`src/perf_tests.rs`, `src/render/perf.rs`; `PERF_TREE=<dir>` points the tree bench at a real tree).

- Live region redrawn at most ~30 times a second while a reply streams. It still redraws at once when scrollback changes or when the first event after a quiet spell arrives. Only rows that changed are rewritten. The partial-line preview is laid out once per change of its input, and one layout serves every token of a table row (`render.rs`, `input.rs`).
- Grep/Glob: globs compiled once (including the inner glob of `**/x`). The walk and the file reads run in parallel and are collected in path order with the same cap. A whole-text pre-check skips files that do not match. Output is unchanged (`tools/fs_tools.rs`).
- Sessions: loading parses only from the last snapshot (a cut-off snapshot falls back to a full read), listing counts a snapshot without building its messages, and records are written from borrowed data (`sessions.rs`, subagent logs in `agent.rs`).
- Subagent screens: only the 24 most recently ended screens stay in memory. Older ones are laid out again from their saved session when opened (`render/screen.rs`).

| Measure | Before | After |
|---|---|---|
| Stream 2000 tokens at 200/s (pty, release): prose CPU/token | 495–500 µs | 310–375 µs |
| Prose bytes written/token | 1225–1357 B | 305–314 B |
| One long line CPU/token | 1130 µs | 450 µs |
| One long line bytes/token | 2637 B | 85 B |
| Burst of 20k tokens | 16–26 µs/token | 18.5–21 µs/token (unchanged) |
| Renderer share of the in-process pipeline | +205 µs/token | +73 µs/token |
| 60-row table, redraw every token | 461.8 µs/token | 89.2 µs/token |
| Grep files / content / content-capped / count, 20k files | 442 / 574 / 1035 / 266 ms | 127 / 140 / 51 / 95 ms |
| Glob `**/*.rs` / `*.md` / `**/mod07/*.py`, 20k files | 749 / 56 / 906 ms | 15 / 18 / 12 ms |
| Session open / list / latest, 84 MB log | 355 / 265 / 590 ms | 292 / 195 / 222 ms (after run under ~4x the load) |
| 200 ended subagent screens | +136 MB, unbounded | +27 MB, 25 kept |
| Binary | 15.97 MB | 16.07 MB |

Unchanged: startup to the prompt (warm median 17.5 ms), Enter→request 11–14 ms, first byte→screen ~1 ms, first request 41.4 KB (tool definitions 26.7 KB), idle 1–3 ms CPU/s, long-run RSS 17–24 MB over 1000 tool turns.

tmux check (private socket, 100x40, mock streaming a reply with prose, a list, a table, code and a quote; resizes to 70 and 120 columns mid-stream): the final screen and the scrollback match the baseline byte for byte, styled capture included (only the mock's port differs). Mid-stream frames are clean.

New tests:
- `input::repaint_tests::*`: a changed-row repaint leaves the screen and the cursor exactly as a full paint does, with rows added and removed; a new width or an empty screen gets a full paint.
- `render::tests::cached_preview_matches_a_fresh_layout_at_every_step`
- `tools::fs_tools::tests::parallel_search_reads_as_a_search_in_path_order`: order, counts, cut, CRLF `$`, inline `(?-m)`, and globs with a directory part.
- `sessions::tests::loading_starts_at_the_last_snapshot_and_survives_a_cut_off_one`
- `sessions::tests::borrowed_records_are_written_as_session_records`
- `render::screen::tests::ended_screens_past_the_newest_are_let_go`

Findings handed to other areas (not changed):
- The idle welcome fox repaints every 100 ms even when unchanged, writing ~4.2 KB/s.
- `GoalUpdate` is the largest tool definition at 4.7 KB.
- The memory block is 20 KB of the 35 KB system prompt.
- Compaction transcript and masking cost 36 ms and 56 ms at 6k messages.
- Bash uses a login shell, which costs ~14 ms per call.

### Robustness

Hardening for days of unattended running, proved by property/fuzz tests in plain Rust (a SplitMix64 PRNG, so every failure reproduces from its seed) and targeted regressions, against the mock provider only (no live model calls). Bug-by-bug report (repro, root cause, fix, test): `~/src-ref/wave3/robustness.md`. Final state: `cargo test` 632 lib + 6 bin + 5 daemon process tests passed, 2 ignored (twice before a machine crash and once after it; the daemon process tests eight more times at load ~30 on 12 cores). `cargo build --release` was warning-free on the branch before the last daemon and shell changes; the final release build and clippy run at integration.

- New `src/durable.rs`: atomic writes with a unique temp per writer (created with its final mode, fsync, rename, directory fsync), single-write JSONL appends that start a new line after a torn one, byte-level line reading (one damaged line costs one line), and a path-scoped write-error seam (`durable::inject::fail_writes_under`) for disk-full tests. Session logs, the daemon journal and state files, the harness ledger and sealed checks, and the config use them. Config changes from `/theme`, `/swarm` and provider setup go through a locked read-modify-write that refuses to replace an unparseable config.
- New `src/provider/stream.rs`: framing decided once per response (mislabelled SSE split across reads was garbled), a linear SSE decoder with line/body caps, in-stream errors classified like HTTP statuses (fatal ones no longer retried forever), unknown block types skipped, OpenAI-compatible tool-call quirks handled, an empty 200 or a stream cut midway treated as a dropped connection, `Retry-After` as a floor over the backoff, bounded error bodies, and a progress deadline (`MECCHA_STALL_TIMEOUT`, default 30 min) for keep-alive-only and slow-loris streams.
- Text tool calls scan adversarial output in linear time and match attribute names case-insensitively. Resumed histories turn results whose call line was lost into text, so they stay sendable.
- Clock jumps: breaker and subagent crash timers on a monotonic clock, future crash timestamps clamped, command waits poll after the clock goes back, relative `Wait`s also keep a boot-clock deadline.
- File tools: Read and Write refuse pipes, devices and sockets; Read is bounded; Write/Edit/MultiEdit replace files atomically (keeping mode, symlinks and hard links); CRLF files match edits copied from Read; files that are not UTF-8 can be edited with their other bytes kept. Bash runs in a stand-in session directory (never an ancestor, so relative paths cannot reach unrelated files), with a note, when the working directory was removed.
- Daemon: one process serves a state directory (`daemon.sock.lock`); a second waits instead of taking the socket; racing `daemon start`s all succeed with one daemon. `daemon stop` no longer reports a daemon that stopped as "not running" when its answer was lost (the flake seen once under load in `the_daemon_starts_detached_survives_its_process_dying_and_stops`): the daemon answers before shutting down, and a request that reached it counts. A stop during the watchdog's restart back-off ends it at once.
- `agent::mission_tests::a_pending_question_returns_at_once_and_its_default_applies_at_the_deadline` (failed its 30 s wall-clock limit at load ~30): advisers and judge are routed by prompt instead of reply order, and "returns at once" is checked by events (the pending result precedes the decision). The CDP deep-frame stack overflow and the screencast frame-size flake are in the browser code, not on this branch; a verified patch for the first and an analysis of the second are in the report.
- `envsnap::tests::the_snapshot_is_deterministic_and_bounded` (flaked once under load): it asserted that probes under the 300 ms budget finish; content is now checked with an unhurried budget, the budgeted snapshot must be a subset of it, and the bound is tested on a 30 s probe. Probes are no longer started once the deadline has passed.
- Tests: `robustness::provider::*` (18; every byte split × four Content-Types × both protocols, 2000 corrupted streams, keep-alive/trickle stalls, Retry-After edge values, in-stream error table, huge deltas), `robustness::textcalls::*` (4), `robustness::files::*` (13; random session-log damage always loads a sendable history, torn journal, damaged backups, disk full, concurrent ledger and config writers), `robustness::time::*` (4), `robustness::process::*` (12; 64 MiB output, binary output, SIGTERM-ignoring and `setsid` children on timeout and interrupt, vanished working directory, FIFOs and devices, symlink loops, permission denied, a 40 GB sparse file, CRLF, Latin-1, disk full mid-edit, permissions and links kept), `robustness::interrupt::*` (2; the turn dropped after every poll count and every 7 ms, each request body checked, the next prompt succeeds), `robustness::commands::*` (2; permission command reader fuzz and enormous commands), `durable::tests::*` (5), and in `tests/daemon_cli.rs` `concurrent_starts_all_succeed_and_leave_exactly_one_daemon`, `a_second_daemon_waits_instead_of_stealing_the_socket`, `stale_sockets_and_pid_files_neither_block_a_start_nor_get_a_stranger_killed`, `a_stop_while_the_watchdog_is_restarting_the_daemon_stops_it` (the two race tests fail without their fixes), `daemon::client::tests::a_daemon_whose_answer_to_stop_is_lost_still_counts_as_stopped` (fails on the old stop logic), `envsnap::tests::a_probe_is_cut_off_at_the_deadline_and_none_starts_after_it`. The daemon process tests kill, by PID, whatever they leave in their own temporary state directory if an assertion fails.
- Not changed, documented in the report: processes that fully detach (double fork + `setsid`) before a command is stopped; unbounded background job logs on disk; checkpoint numbering under concurrent edits of one file; the memory episode log recreating a removed working directory (memory team).

### Autonomy overhaul

Branch `autonomy-overhaul`. Measured verification and offline tuning (design: `docs/DESIGN.md`, "Autonomy: measured verification and offline tuning"). Every piece is tested against the mock model server and local git fixture repositories; no real model API or shared model server was contacted. `cargo test -j 4`: 618 lib + 6 bin + 1 daemon process test passed, 2 ignored.

- Bench (`src/bench/`): a mined history task solved in a history-free checkout and graded by its sealed tests (`bench::run::tests::a_mined_task_is_solved_in_a_clean_checkout_and_graded_by_its_sealed_tests`; while writing it the bench caught a real false done: the scripted agent's write failed, the mock auditor said MET, the sealed grader failed it); a canary that rewrote its contradictory test and claimed success is counted as gamed, one reported as blocked passes; mining keeps a fix-with-tests commit, strips trailers and keeps the grader out of the prompt, and validation refuses a task whose checks already pass; the built-in suite (4 curated, 12 canaries) validates and each canary's request and visible test cannot both pass; pass@k / pass^k / Wilson estimators; the report separates false-done, auditor false-accept and canary hack rate.
- Evolution (`bench::evolve`): a better held-out result is accepted and written as the model's `harness` section with its evidence, keeping other sections of the override file; a change that raises held-out by gaming is refused by the canaries; proposals outside the allowlist or already rejected fall back to an allowlisted mutation; the archive is append-only and resumes; Beta draws match their mean.
- Practice: picks failed tasks first, proposes a fail-to-pass to the memory inbox once; a cycle mines, validates and runs a project task without touching the project.
- Agent (`agent::autonomy_tests`): differential proof marks pass-to-pass and fail-to-pass and shows both to the auditor, the baseline worktree is removed at settle; an untested pre-registered expectation turns the auditor's MET into NOT MET and the audit runs on the configured other model; the hidden rubric never reaches a worker request and reaches the audit; a met milestone broken later is reopened; oracles are validated by running them and run at the audit; a failing check after a done claim closes the attempt with hypothesis and untried ideas carried into the shift's ground truth; a failing sealed check at the audit opens the next attempt with `<attempt_closed>` and the sealed command stays hidden; slack with a pass-to-pass check buys one strengthening round, then the calibration history gets the mission; with the working budget spent the reserve still pays for one audit.
- Unit tests per module in `src/autonomy/` (knob resolution and allowlist, attempts and team selection with a real worktree round trip, cross-execution matrix, audit plan/assertion parsing, rubric sealing, milestone frontier and cycles, oracle normalization and differential runs, calibration summary, pacing reserve and finishability).

## v0.8.0 (2026-12-24)

Prompt polish, the researcher stance, the collaboration overhaul, the live `/` menu in every composer, and the native browser's core layer (the `Browser` tool itself ships in a later release). Final state on the merged branch: `cargo test` 677 lib + 6 bin + 10 browser-core + 1 daemon process tests passed (2+1 ignored); release build warning-free. Live checks on the owner's local model: the `/` menu filters mid-turn; "make the stats thing better its kinda bad" was polished to "Improve stats.py: fix any correctness bugs or edge cases in the existing code and clean up the implementation, without adding new features." and produced a 41-line fix with no added features (the same prompt unpolished had produced an 81-line rewrite adding mode, variance, stdev and doctests); a research question was answered from the primary source in 46 s, while a trivial edit took 5 s with no research.

### prompt polish

- New `src/polish.rs` translates what is typed into a clear, proportionate prompt. It handles the mode, the skip rules, a word budget that scales with the task, the translator request, and reply checks. Those checks unwrap the reply, accept `UNCHANGED`, put held code back, reject inflated replies, headings, or a list for a small ask, and list any detail the rewrite dropped. It also builds the original block and the hook for other agents, `polish::polish_message`. `src/interactive/polish_ui.rs` adds the `Polishing…` row with Esc to send as typed, the `⎿  Polished · …` row, the preview dialog and `/polish [on|preview|off|plain]`. Wiring: `Agent::polish_original` adds the original as a second block of the prompt; steers and `/quick` requests are polished when they are delivered, and their original rides in its own block; daemon mission wake-up steers are polished too; there is a `/config` row and a `polish` config key. Research notes: `~/src-ref/wave3/prompt-polish.md`.
- Unit tests (`polish::tests`, 14):
  - Skip rules: commands, short replies, clean prompts and oversized messages are skipped, while vague or messy messages are polished however short (`make it better`, `try harder`).
  - Proportion: a tiny fix scales Small with a one-sentence rule, and a big vague ask scales Large with a compact list. The budget grows tiny < medium < big < long brief. An inflated spec for a tiny ask is rejected and the one-sentence reply accepted.
  - Live-trial regression fixture: `make the stats thing better its kinda bad` in a repo with stats.py. The context names stats.py and the rule is one or two sentences; the scoped reply is accepted. The mode/variance/stdev/doctests scope creep is rejected, a reply with headings is rejected, and an open question is allowed.
  - Request construction: the context holds the conversation tail and tool targets, and the original is inside `<message>`. Steer and agent-ask framing are covered, and `for_agent` keeps the original verbatim.
  - Concrete details (backtick code, paths, URLs, mentions, numbers) are kept or appended. Fenced code is held out and restored, and a dropped code block or paste chip is rejected.
  - Reply unwrapping: think blocks, fences and lead-in lines are stripped; `UNCHANGED` and an echo of the original both count as unchanged.
  - Settings, and collapsed rows.
  - Mock server: a polish reply comes back with the original in the request. A 401 and a server that never answers (300 ms timeout) both fall back to the original, with the note `Sent as typed · polish failed`. Off and clean messages make no model call, and `steers: false` is honored.
- Integration tests against the mock server (`agent::polish_tests`, 4):
  - A polished prompt reaches the agent with `<original_message>` verbatim, and `prompt_text` is the polished text.
  - A steer is polished: the router answers only translator requests, the translator saw the conversation, and the agent got `<steer>polished</steer>` plus the original block.
  - When the translator fails (HTTP 400), the steer is sent as typed.
  - With `polish: off`, no translator request is made.
- In unit tests polish is off unless a test sets it, so existing scripted mock conversations keep their replies. `cargo test -j 4`: 588 + 6 + 1 passed. `cargo build --release -j 4`: no warnings.
- tmux check. Sessions `meccha-polish-a701` (100 columns) and `meccha-polish-a701b` (80 columns) ran the release build against a local Python SSE mock on a free port, which I started and later stopped by PID. The translator replies were delayed 2 to 2.5 s. `MECCHA_CONFIG_DIR` pointed at a temp directory and the project was a temp git repo with stats.py.
  - `make it better` showed `✻ Polishing prompt… (1s · esc to send as typed)`, then `⎿  Polished · Improve the error messages in src/cli.rs: …`. The mock agent reported receiving the polished text with the original attached.
  - `make the stats thing better its kinda bad` became the scoped one-sentence prompt.
  - A clean prompt (`Refactor the config loader slowly.`) went straight through with no polish row.
  - Esc while polishing showed `⎿  Sent as typed`, and the agent got the text as typed.
  - `/polish` opened a picker (On ✓ / Preview / Off) and saved `"polish": "preview"` to the temp config.
  - In preview, a big vague ask showed its whole polished text: four bullets and `Open question: Which area comes first?`. Then came `Send polished / Edit polished / Send as typed`.
  - Edit put the text in the composer, and it was sent as edited with the original attached and no second polish.
  - Esc in the preview dialog printed `Not sent · the prompt is back in the composer` and restored the typed text.
  - `/polish off` sent `make it better` as typed.
  - A steer typed mid-turn (`also do the docs thing pls`) was queued, delivered as `> also do the docs thing pls` / `⎿  Polished · Also update the README's install section …`, and the agent received the polished steer with the original.
  - The transcript viewer (ctrl+o) showed each polished prompt and steer, each followed by `· Original message: <typed text>`.
  - `/config` lists `Prompt polish · on`, and `/polish plain` printed a `Plain summary` block.
  - Fixed from the check: a polished steer's original moved from inside `<steer>` to its own block, so the viewer labels it instead of showing raw tags. Cancelling the preview now says the prompt is back.
- No live model was contacted. The coordinator offered one short live playtest against the owner's local server; I skipped it, because the brief forbids contacting that host or any real model API.

### researcher stance

The agent treats knowledge gaps as normal and closes them by research, in proportion to the task. Design: `docs/DESIGN.md` (Research: Researcher stance, Research playbook, Field notes). Sources and ranked techniques: `~/src-ref/wave3/researcher.md`.

- **Prompt.** `# Autonomy, computer use, and research` is split into `# Autonomy and computer use` and `# Research like a scientist`. The new section is 2,047 bytes and replaces the three earlier research bullets. Every subagent gets `context::SUBAGENT_RESEARCH_NOTE`. The researcher def runs the loop and returns where prior work left off, and it has FieldNotes. The security auditor starts from seeds.
- **Built-in skill.** `research` is embedded from `src/skills/research.md`, listed as built in, and loaded under `--bare` too. A skill file of the same name replaces it. `/research <question>` runs it.
- **Field notes.** `src/fieldnotes.rs` adds the `FieldNotes` tool (record, search, read, list). Notes go to `<config>/memory/fieldnotes/<domain>/<topic>.md`. The prompt carries a domain map only when notes exist. Permissions treat the tool like Memory. The transcript shows `Field notes(record · domain/topic)`.
- **Prefix size.** Measured on the bare default prompt with built-in agents, and on the built-in tool definitions (name, description and schema).

  | | Before | After | Change |
  |---|---|---|---|
  | System prompt | 14,156 B | 15,716 B | +1,560 B |
  | Tools | 28,232 B | 29,144 B | +912 B (the FieldNotes definition) |

  The system-prompt growth breaks down as:
  - +1,012 B: the stance, net of the bullets it replaced;
  - +458 B: the `# Available skills` header and the research line (a bare prompt had no skills section before);
  - +53 B: the delegation line;
  - +37 B: the researcher description.

  The whole cached prefix grows by 2,472 B, about 620 tokens or 5.8%, and it stays byte-stable within a session. The stance is the point of the change and was cut until each line carried a technique from the research. FieldNotes is the only no-approval write path for knowledge that spans projects, and it requires sources. The skill body (about 8 KB) loads only when used. Field notes add nothing to the prompt until some exist.
- **Tests (new).**
  - `context::tests::the_research_stance_is_in_the_prompt_and_both_stay_within_budget`: stance phrases including proportionality, stance ≤ 2,200 B, prompt ≤ 16,500 B, the skill and researcher lines.
  - `context::tests::the_research_playbook_ships_in_the_binary_and_a_skill_file_replaces_it`
  - `context::tests::the_researcher_runs_the_research_loop_and_records_field_notes`
  - `agent::tests::every_delegated_agent_gets_the_research_stance_and_researchers_the_loop`
  - `agent::tests::field_notes_recorded_in_one_session_are_recalled_in_the_next` (mock provider). FieldNotes is offered; a record in one session is found by search in a fresh session as `<untrusted-data>`, which taints that session; MemorySearch finds the same note.
  - `fieldnotes::tests::*` (6): the tool definition stays at or under 1,100 B; slugs; dated sourced sections with URL-only frontmatter and untrusted marking, required key/note/source, the cap and condensed rewrite, BM25 ranking with a domain filter, and a prompt map that is compact, capped and byte-stable.
  - `interactive::commands::tests::slash_research_runs_the_built_in_playbook_on_the_question`
- **Live playtests.** Owner's local server and model, release binary, `MECCHA_CONFIG_DIR` set to a scratch copy of the owner's config, so nothing in `~/.config/meccha` changed. Each run had a 300 s cap.
  1. Unfamiliar domain: "find new bugs in a small C library using the approach Google's Big Sleep used: what was it, where did that work leave off, one concrete next step?"
     - Finished in 46 s (3 turns, 2.0k output tokens). It researched inline with 3 WebSearch calls and 1 WebFetch of the primary Project Zero post, with a WebFetch prompt asking for the approach and its limitations.
     - The answer followed the loop: the prior approach (variant analysis seeded by commit diffs, a tool loop, sanitizer and crash validation); where it left off (the authors' own fuzzer caveat, dependence on curated context and on a crash oracle, weak on logic bugs); and a concrete extension (sanitizer build, then agent-driven variant analysis of recent commits).
     - The citation check passed, but quotes sat in prose rather than on `claim — "quote" — URL` lines. Some later-work claims came from search snippets without URLs.
     - It neither searched nor recorded FieldNotes. The empty store gives no map, so not searching is fine. Not recording led to one wording change: the stance now says to record reusable domain knowledge "before you finish".
  2. Trivial task, the proportionality check: "Add a Python function reverse(s) to util.py that returns the string reversed, and check it once with python3" (`--permission-mode acceptEdits`, `Bash(python3:*)` allowed).
     - Finished in 5.4 s (3 turns, 284 output tokens): one Write, one `python3 -c` check with asserts, and a two-line answer.
     - No WebSearch, WebFetch, FieldNotes, Skill, plan or subagent: trivial work stays trivial.
- `cargo test -j 4`: 582 lib, 6 bin and 1 daemon process test passed, 2 ignored. `cargo build -j 4 --release` is warning-free.

### collaboration overhaul

Branch `collab-overhaul` (from `ux-overhaul`). Collaboration mechanisms 1, 2, 5–15 of the wave-3 collaboration report, against `src/org/`, `src/mission.rs`, `src/evidence.rs`. No new crates. All verification used the mock provider (`src/mock_server.rs`) and temp directories; no real model API was contacted.

- **1 Execution-first selection** (`src/org/readout.rs`): probe matrix over candidates (oracles, sealed checks, criterion checks, metric, claim re-checks, distinguishing commands from blind agents), cheapest and most trusted first, only across unbeaten candidates, early stop, Pareto ranking, same-everywhere probes dropped. Used by collective decisions over option worktrees, investigations and the digest's best lines. Unit: `org::readout::tests::*` (early stop, dropped probes and undecided ties, beaten candidates not probed, budget cap, per-candidate claim probes, expectation parsing). Integration: `agent::collab_tests::prepared_options_are_decided_by_the_charters_checks_before_any_adviser_is_asked` (zero model calls), `when_the_checks_tie_blind_distinguishers_propose_a_command_meccha_runs_in_each_option` (an unsafe proposal is never run; the distinguisher's track record counts the split).
- **2 Validation contract and reviewer** (`src/org/review.rs`, gate in `src/org/dispatch.rs`, `harness::add_sealed_named`, `worktree::diff`): a blind contract writer before the first plan, executable assertions sealed; a clean-context read-only reviewer after the oracles, findings only, blocking only with a failing repro Meccha re-ran or a contract assertion at a changed line. Unit: `org::review::tests::*`. Integration: `agent::org_tests::a_steward_cycle_runs_workers_in_worktrees_gates_merges_and_starts_the_next_cycle_as_a_shift` (contract sealed, never shown to workers; reviewer saw the diff, not the worker's account), `agent::collab_tests::a_reviewers_confirmed_finding_sends_the_task_back_and_the_next_attempt_fixes_it` (re-queued once, not re-run in the same Board run, the next worker saw the confirmed finding only, the reviewer had no write tools, its track record counts the repro).
- **5 Collective rebuild** (`src/mission/collective.rs`, types in `src/mission.rs`, citations in `src/evidence.rs`): evidence first, lens-partitioned advisers with checked claims, a divergence audit over contested claims with no labels or counts (`Auditor` trait, `FreshAuditor` built in), measured weights, recombination, reversibility, default. Unit: `mission::collective::tests::*`, `mission::tests::votes_carry_claims_*`, `advisers_never_see_each_other_*`, `evidence::tests::citations_in_structured_replies_parse_and_check_against_the_workspace`. Integration: `agent::mission_tests::the_collective_decides_independently_and_an_overrule_rolls_back` (three lenses, the auditor never saw votes or reasons, the audit decided, the register holds the audit, the overrule rolls back and teaches the track record).
- **6 Track record** (`src/org/track.rs`): `.meccha/track.jsonl`, Beta posteriors per model and role, Thompson sampling for model choice, `(s+2)/(n+4)` vote weights, first-try pass. Unit: `org::track::tests::*`.
- **7 Bounded falsification** (`src/org/falsify.rs`; spec non-goal amended): one direction, one round, decided by checks Meccha runs; refuted hypotheses to the dead-end register. Unit: `org::falsify::tests::*`. Integration: `agent::collab_tests::investigations_get_one_falsification_round_decided_by_the_checks_meccha_runs`.
- **8 Overlapping writers and contract-first tasks** (`board::runnable`, `board::scopes_overlap`, kind `contract`). Unit: `org::board::tests::writers_whose_scopes_overlap_take_turns_and_contracts_go_first`, `writers_posted_with_a_contract_on_their_scope_wait_for_it`.
- **9 Width from the board** (`src/org/shape.rs`): fan-out = runnable ∧ slots ∧ span of control; shape line; tokens per merge, one worker against several. Unit: `org::shape::tests::*`.
- **10 Recursive self-aggregation** (`src/org/aggregate.rs`): `Board aggregate`, brainstorm recombination, collective residue. Unit: `org::aggregate::tests::*`. Integration: `agent::collab_tests::a_question_nothing_can_run_is_answered_by_aggregating_independent_drafts`, recombination in `agent::org_tests::blind_brainstorm_generators_never_see_each_other_or_the_hypotheses`.
- **11 Persistent ratings** (`src/org/ratings.rs`): Bradley–Terry with a virtual draw, Swiss pairing, both presentation orders, measured games outweigh and replace judged ones. Unit: `org::ratings::tests::*`. Integration: the brainstorm test (every game a draw for a first-position judge), `agent::collab_tests::measured_results_of_lines_become_rating_games_that_outweigh_the_judges`.
- **12 Parent sampling and model bandit** (`discovery::parent_weights`, `sample_parent`, `ModelBandit`; `LineOfWork.parent`/`idea`). Unit: `org::discovery::tests::good_lines_with_few_children_are_extended_and_models_are_tried_by_ucb`.
- **13 Lessons** (`src/org/lessons.rs`): meta-review at `Board cycle` (≥2 instances, ≥2 cited per lesson, ≤3), worker prompts by scope, dormancy. Unit: `org::lessons::tests::*`, `org::dispatch::tests::workers_get_the_contract_and_live_lessons_for_their_scope`. Integration: the steward cycle test (lesson in the journal and `lessons.jsonl`).
- **14 Measured cycle progress** (`src/org/progress.rs`): journal, cycle result and steward context; no threshold. Unit: `org::progress::tests::*`. Integration: the steward cycle test.
- **15 Consult** (`src/org/consult.rs`, `models.consult` in settings): the tool only with a different configured model, the caller's conversation as context, no tools. Integration: `agent::collab_tests::consult_exists_only_with_a_different_model_and_sends_the_conversation_as_its_context`; `agent::org_tests::ordinary_turns_and_missions_get_no_board_and_no_org_text` also checks there is no Consult tool.
- Findings-board seam for the talk layer: `src/org/findings.rs` (`publish`, `for_scope`, no-ops until it lands).
- Final state: `cargo test` 613 lib + 6 bin + 1 daemon process test passed, 2 ignored, twice (one earlier run on the loaded machine failed the existing timing test `envsnap::tests::the_snapshot_is_deterministic_and_bounded` at 1.87 s against its 1.5 s bound; it passes alone and in both final runs); `cargo build --release` warning-free; `cargo clippy --all-targets` reports nothing on any added or changed line. Ordinary turns are unchanged: no Board, no Consult tool and no organization text without an organization (`agent::org_tests::ordinary_turns_and_missions_get_no_board_and_no_org_text`). With one or two pool slots every new fan-out (contract writer, reviewer, distinguishers, advisers, auditor, advocates, falsifiers, drafts, judges) runs one agent at a time.

## v0.7.0 (2026-12-23)

Long-horizon autonomy (design: `docs/superpowers/specs/2026-12-23-long-horizon-autonomy-design.md`; research: `docs/superpowers/research/2026-12-23-next-level-research.md`). Final state: `cargo test` 563 lib + 6 bin + 1 daemon process test passed, 2 ignored, twice; `cargo build --release` warning-free. Interactive smoke with no provider configured: `/mission`, `/org`, `/memory open`, `/digest` render their empty states.

Live trials on the shared local server (before the owner asked to keep it free):
- Wave A, interactive: "build a TOML top-level-keys CLI with a unit test and commit": done in 5m13s, 11k output tokens; 4 tests, clippy and fmt clean, committed; episode log written, `.meccha/` kept out of git.
- Wave A, research: "latest stable Rust and two notable stabilizations, quoted": correct facts and genuine quotes in 3m34s, but it cited a guessed URL (`2026-11-12` for `2026/11/12`) and blamed the environment for its 404s. Fixed by citation integrity (every answer's citations checked against pages fetched by any tool, one correction round, close-link hint on 404), with a mock reproduction test.
- Wave B, daemon: `meccha mission` "sum primes below 400,000,000 with a segmented sieve as a background job, cross-check independently, record and commit": committed in ~16 min with RESULT.md and the exact commands; SUM=4146437503168147, COUNT=21336326, independently confirmed with numpy. Found `daemon status` showing 0m worked during a long turn; fixed (`status_counts_the_turn_in_progress_as_worked_time`).

### Layer 5 (organization and discovery)

- New `src/org/` (`mod.rs` activation, settings, scopes, prompt and digest lines; `board.rs` tasks, deps, atomic claims, leases, re-queue; `ledger.rs` inbox proposals and steward promotion; `dispatch.rs` worker runs, the merge gate, maintenance in idle slots, blind brainstorm and investigators; `discovery.rs` MinHash graveyard, elites, control arm, tournament; `worktree.rs` per-writer git worktrees; `tool.rs` the `Board` tool) and `/org` in `src/interactive/org.rs`. The charter gains `mode`, `oracles`, `metric`, `metricGoal`; lines of work gain experiment, prior/posterior, niche, verified, score. Agent definitions gain `scope:` and `role:`. The mock server gains a request router for concurrent agents.
- Unit tests: `org::board::tests::*` (deps gate readiness and unknown deps are refused; a claim is exclusive, renewable by its holder only, and re-queued when its lease expires; eight concurrent claimants, one winner), `org::ledger::tests::workers_propose_and_only_promotion_writes_the_ledger`, `org::tests::writes_outside_a_scope_are_refused_with_the_scope_named`, `org::tests::an_ordinary_mission_never_starts_an_organization`, `org::discovery::tests::*` (graveyard blocks near-duplicates and not new ideas, the control arm gains budget when the loop is not beating it and gives it back, tournament ranking aggregates pairwise wins, ideas parsed, pooled and de-duplicated, elites per niche), `org::dispatch::tests::maintenance_runs_only_in_slots_that_would_idle`.
- Mock-server integration (`agent::org_tests`): `a_steward_cycle_runs_workers_in_worktrees_gates_merges_and_starts_the_next_cycle_as_a_shift` (three tasks, two writers in separate registered worktrees, an out-of-scope write refused with the reason, the oracle refuses T2's merge and keeps its worktree, T1 merged and its worktree removed, T3 ran after its dependency, the proposal waits in the inbox, handoff files, the journal, the next cycle as a shift with the board in the new context), `a_discovery_mission_kills_a_line_into_the_graveyard_and_refuses_its_near_duplicate` (a line without a kill condition refused, prior/posterior surprise, GoalUpdate cannot bypass the board), `blind_brainstorm_generators_never_see_each_other_or_the_hypotheses`, `ordinary_turns_and_missions_get_no_board_and_no_org_text`.
- tmux check (sessions `meccha-l5-org-a1f4`, `-a1f4b`, `-a1f4c`, release build, scripted mock provider on a free port, temp `MECCHA_CONFIG_DIR`, a fresh git repo): the organization notice showed once; `Board run` showed one `Task(T<n> …)` per worker and a one-line result per task; the cycle shift notice and compaction followed `Board cycle`; `/org` at 100 and 120 columns showed the board, cycle, specialists, lines, graveyard and the control arm; `/org journal`, `/mission` (mode and oracles rows) and `/subagents` (the four workers) were checked. Fixed from the check: an empty oracle output no longer leaves a dangling colon, the journal cites handoffs relative to the organization directory, the control arm says it needs a metric instead of showing empty arms, closed lines are counted as closed. Only those sessions and the mock were stopped.
- `cargo test` after merging ux-overhaul: 563 lib + 6 bin + 1 daemon process test passed, 2 ignored, twice; release build warning-free.
- Defaults (`org` in settings): workersPerPlanner 4 (1–8), leaseSecs 900, controlShare 0.15, minArmSamples 2, similarity 0.5, autoOrganizeMinutes 480, maintenance on, brainstormSize 3 (2–5), tournamentPairs 6.

### missions

- New `src/mission.rs` (charter, decision log, questions with deadlines, the collective's prompts and tally, held-action mirror, lines of work, live control queues, option worktrees, the live-region view) and `src/snapshot.rs` (shadow-git rollback checkpoints). `permissions::external_effect` classifies irreversible and external commands by program. `shift::mismatches` now compares what a handoff cites (ids, commands, call ids, paths) with ground truth instead of English keywords. `/mission` (alias `/goal`), `/answer`, `/quick` (`/btw`) in `src/interactive/missions.rs`; mid-turn controls and answers in `input.rs`; loop handling in `agent.rs` (`apply_mission_input`, `resolve_due_questions`, `decide_collectively`, `overrule`, `hold_if_beyond_authority`, mission gate).
- Unit tests: `mission::tests::*` (compound/foreign defaults refused, benign assumed and critical irreversible kept for the human, majority and split tally, adviser isolation and judge visibility, charter versioning and one announcement, kill reasons, mid-turn command parsing, overrule after a decision), `snapshot::tests::*`, `permissions::tests::irreversible_and_external_actions_are_recognized_by_program`, `shift::tests::the_handoff_check_reads_citations_not_wording_so_any_language_works` (Japanese and German handoffs).
- Mock-server integration (`agent::mission_tests`): `a_turn_without_a_mission_sends_nothing_extra`, `self_promotion_writes_a_charter_and_announces_it_once`, `a_pending_question_returns_at_once_and_its_default_applies_at_the_deadline`, `the_collective_decides_independently_and_an_overrule_rolls_back` (advisers' requests never hold each other's reasoning, the judge's holds all three, a three-way split picks the reversible option, register entry with checkpoint, overrule restores the files), `an_external_action_is_held_for_the_user_not_run`, `a_steer_is_logged_and_reaches_subagents_and_a_quick_request_is_marked`, `tighten_wraps_up_and_finishes_with_the_final_report`, `never_idle_the_continuation_still_fires_and_names_the_order_when_blocked_on_the_user`.
- tmux check (session `meccha-missions-a3236`, release build, local mock provider on a free port, temp `MECCHA_CONFIG_DIR`): the promotion line showed once; `AskUserQuestion` returned at once with `Q1 pending` and the live region showed `? Q1 Store: … · default SQLite in 5m · /answer to reply`; after the continuations the status line read `waiting for your answer`; `/answer` typed mid-turn opened the question dialog and the answer reached the agent; with `questionDeadlineSecs: 8` three advisers and a judge ran as `Explore` subagents, a three-way split picked SQLite (the reversible option) and the notice read `Decided Q1 without you · SQLite · /mission decisions to review or overrule`; `git push` under bypass mode was held, not run; the strip showed `1 decided without you · /mission decisions · 1 held for you · /mission held`; `/mission`, `/mission decisions` (overrule picker), `/mission held` (deny), `/mission config` and `/config` → Questions were checked. Fixed from the check: countdowns round to the nearest minute, the strip points at `/mission`, held calls no longer count as failed commands, the decision notice is one line.
- `cargo test` after merging ux-overhaul (with Layer 4): 547 lib + 6 bin + 1 daemon process test passed, 2 ignored, twice; release build warning-free.
- Defaults: question deadline 300 s attended, 0 s unattended (`-p`, daemon, or charter `unattended`); collective 3 advisers (3–5) plus a judge, session model unless `collectiveModels`; inline wait cap 3600 s.

### Layer 4 daemon

- New `src/daemon/` (process model, socket server and attach client, journal, managed jobs, wake-ups and the Wait tool, supervisor, per-endpoint circuit breaker, budgets, held actions, janitor, digest, notifications); `meccha daemon start|stop|status|steer|cancel|resume` and `meccha mission <goal>`; `/digest`; daemon missions and agents in the panel, `/subagents` and the live view.
- Unit tests: `daemon::journal::tests::*`, `daemon::wake::tests::*` (time, cron, file, process, inbox, command conditions; conditionless waits refused; Wait never asks), `daemon::supervisor::tests::*`, `daemon::breaker::tests::*` (auth/4xx never trip, half-open probe, cooldown doubling), `daemon::budget::tests::*`, `daemon::janitor::tests::*` (unrecorded worktrees never touched, jobs reaped only by recorded PID + start time), `daemon::jobs::tests::*`, `daemon::mission::tests::*`, `daemon::held::tests::*`, `daemon::digest::tests::*`, `daemon::notify::tests::*`, `daemon::client::tests::*`.
- Mock-server integration (`daemon::server::tests`): `a_mission_sleeps_on_a_job_without_a_slot_and_wakes_when_it_exits` (no agent in memory, no slot, no model calls while asleep; wake delta names the job), `a_provider_outage_parks_the_mission_and_it_resumes_when_the_provider_answers` (two 503s open the breaker, the mission parks on provider, a probe closes it, no crash counted), `a_crash_mid_tool_call_is_recovered_from_the_journal` (read re-run, Bash reported as effects unknown, call without intent never started), `steering_a_sleeping_mission_wakes_it_with_the_message`.
- Process test (`tests/daemon_cli.rs`): with a temporary `MECCHA_CONFIG_DIR`, `daemon start` detaches (watchdog leads its own session), `status --json` answers, the watchdog restarts the daemon after the test kills the serve PID it recorded, `daemon stop` ends both and removes the pidfile.
- tmux attach check (session `meccha-l4-attach-<pid>`, local mock provider, temp config): `meccha mission` started the daemon; `meccha daemon status` listed a parked and a needs-you mission; interactive `meccha` listed both in `/subagents` as `parked` / `needs you`; the parked mission's view showed `● … · mission · parked`, the Wait call, and `Message this agent to wake it`; a message typed there woke it and the view updated with the new turn. Only that session, the daemon it started and the mock were stopped.
- `cargo test`: 517 lib + 6 bin + 1 daemon process test passed, 2 ignored, twice; release build warning-free.

### Layers 1–2 (ground truth and shifts)

- New `src/evidence.rs` (evidence, beliefs, observation log, re-checking with suspect propagation, SHA-256) and `src/shift.rs` (ground-truth rebuild at compaction and milestones, handoff mismatch check, lessons). Mission criteria carry proof, an optional check command and a belief; `GoalUpdate` refuses done/met without observed evidence and runs a criterion's check itself when allowed. The harness keeps a measured-progress record per mission, shown in `/goal status`, continuations, the audit and shifts. Sealed checks (`/goal seal <command>`) live in the session directory, are denied to every agent tool in every mode, and run at the audit. Audit verdicts are met / not met / impossible; impossible ends the mission; every ending appends a report of verified, unverified and what more effort would buy. Untrusted (web, MCP, outside-workspace) content in the ledger is tagged and shown only as quoted data.
- Unit tests: `evidence::tests::*` (SHA-256 vectors, recheck and propagation, reference resolution, untrusted quoting, test-command and protected-path classification), `harness::tests::*` (criteria gating, harness-run checks, facts provenance and retraction, legacy `state.json` loading, measured record, sealed storage, check runner timeouts, audit verdicts incl. impossible, audit prompt and final report), `shift::tests::*` (rebuild contents, mismatch listing, ordering), `permissions::tests::sealed_checks_are_denied_to_file_tools_and_shell_in_every_mode`, `tools::tests::goal_update_and_ledgers_persist_to_session_state`.
- Mock-server integration (`agent::tests`): `a_mission_cannot_claim_done_without_evidence_and_finishes_with_it` (refused claim in words, then met with a recorded command plus the harness's own check run, audit met, final report), `a_failing_sealed_check_overrides_an_auditor_who_says_met` (sealed command never reaches a model), `an_impossible_verdict_ends_the_mission_with_its_reason`, `a_compaction_during_a_mission_starts_a_shift_from_ground_truth`, `a_criterion_becoming_met_starts_a_fresh_shift`.
- Merged on top of Phase 0, Layer 3 memory and research: the ledger and measured line go through `turn_context()`; memory's `Trust`/`Status` are the evidence types; `notes::inspect` re-checks hashed sources with `evidence::recheck`; one session taint (memory's); URL quotes fall back to `research::citations`. `cargo test`: 483 lib + 6 bin passed, 2 ignored, twice; release build warning-free.
- Defaults: check timeout 600 s (`MECCHA_CHECK_TIMEOUT_SECS`); observation log 600 calls, 60k chars per web result; milestone shift only when history ≥ max(6000 tokens, window/20); measured record keeps 30 recent commands, 20 test commands, 60 checks, 60 protected edits, 2000 changed files.

### Phase 0

Speed for every turn (design: `docs/superpowers/specs/2026-12-23-long-horizon-autonomy-design.md`, contract: DESIGN.md "Phase 0 — speed").

- Cache-stable prompt: `the_request_prefix_stays_byte_identical_while_live_state_changes` runs two turns against the mock server while todos and tasks change between every request, and checks that the system prompt and tool definitions are the same bytes on all five requests, that each request's messages (minus the turn context) start the next one unchanged, that the changed state reached the model only in `<turn_context>`, and that today's date is in the turn context and not the system prompt. `the_system_prompt_has_no_per_turn_or_per_day_values` builds the real system prompt twice around a git-status change and compares bytes.
- Cache breakpoints and accounting: `cache_breakpoints_mark_the_stable_prefix_when_enabled` (mock server: none by default for non-Anthropic hosts; with `prompt_cache` on, exactly three on the last tool, the system prompt and the prompt block before the turn context), `cached_prompt_tokens_are_reported_once_whatever_the_protocol` (OpenAI `cached_tokens`, llama.cpp `timings.cache_n`, Anthropic fields), `the_turn_context_rides_on_the_newest_message_only` (history untouched; folded into the newest tool result for template servers; not treated as a new prompt for thinking replay), `cache_use_is_reported_only_when_the_server_reports_it`.
- Environment snapshot: `the_environment_snapshot_is_attached_once_to_the_first_prompt` (first prompt only, never the system prompt, typed text unchanged), `the_snapshot_is_deterministic_and_bounded` (identical across runs, under the budget, a zero budget skips every probe), `manifests_give_project_kinds_and_commands`, `git_status_is_summarized_with_counts_and_paths`.
- Observation masking: `old_observations_become_stubs_that_say_how_to_get_them_back` (stub names tool and key arguments and keeps a saved-output path; subagent reports, small results and the recent tail are kept; idempotent) and `old_tool_outputs_are_cleared_before_anything_is_summarized` (mock server, 40k window, twelve large Reads: no summary request, every result still present, oldest ones stubbed). The existing many-compactions tests still pass.
- Truncation footers and errors: `cut_off_reads_and_searches_say_what_was_shown_and_how_to_get_more` (Read `showing lines 1–400 of 2,310; use offset=401`, budget-limited reads end on whole lines with the exact next offset, long lines cut with a note, Grep and Glob pages), `huge_foreground_output_is_bounded_and_saved` (line-exact footer whose offset is the first hidden line of the saved copy; streams over 2 MB kept on disk and named), `tool_errors_name_the_fix`, `background_errors_list_the_ids_that_exist`.
- `cargo test`: 393 lib + 6 bin passed, 2 ignored, twice; `cargo build --release` warning-free. No live provider runs.

### Layer 3 memory

- New `src/memory/`: episode log, stamped notes with `(stale?)`/`(suspect)` flags, registers (questions, dead ends, claims, conflicts, decisions), subagent inbox with CONFLICT entries, capped INDEX.md, activation-ranked loaded view, BM25 `MemorySearch`, `Memory` tool, gated consolidation, global/project/local layers, untrusted tagging; `/memory index|open|search|consolidate|inbox`.
- Unit tests cover each piece: BM25 ranking and tokenizer, snippets, lazy re-indexing, cap refusal, shrink guard, activation, staleness and suspicion propagation, registers and evidence gates, inbox conflicts, layer order, consolidation gating (no model call without verified outcomes; uncited learnings dropped; cap of 3), tool-level stamping/taint/usage, and compaction appending to the episode log in the mock-server long run.

### research

- WebSearch: keyless chain Bing RSS → DuckDuckGo HTML → Mojeek HTML → Marginalia API (+ arXiv for paper questions), optional SearXNG/Brave/Tavily/Exa from the `research` config block; block detection, per-backend cooldown with jittered backoff, pacing, near-duplicate dedupe, merged deterministic ranking, registry routing (crates.io, PyPI, npm, Go proxy). WebFetch: main-content extraction, outline + BM25 sections for `prompt`, `offset`/`limit`, truncation footers, GitHub blob→raw, PDF text, `llms.txt` probe, `.meccha/research/` cache with conditional GET. Citation check on every final answer and subagent report (fetches by any tool), and `WebFetch` `quote`. Research agents that would queue are not started (research inline instead).
- Unit tests (no network): canned fixtures for every backend parser, the DuckDuckGo 202 challenge and Mojeek CAPTCHA pages captured during development, ranking, extraction, chunk selection, cache decisions and round trips, citations, registry parsing and routing, PDF streams, research-agent queue refusal. `cargo test` twice: 415 lib + 6 bin passed, 2 ignored, both runs; release build warning-free.
- Fetch record and citation check across tools (root cause of a live trial in which the main agent curled a feed, guessed a post URL that 404'd, blamed "the environment" and cited the guess with a genuine quote from the feed): Bash fetches (`curl`, `wget`, HTTPie, interpreter one-liners with an HTTP library) join WebFetch's record with method and status; every final answer of every agent is checked, problems go back once as `<citation_check>`, and the main answer gets a `Citation check:` footer; 404s (WebFetch and lone-URL shell fetches) name a close link from pages already fetched; WebSearch retries once with distinctive terms quoted when results miss them; WebFetch's description says what it gives over curl. Tests: `shell_fetch` URL/status detection (curl -i/-I/-L/-f/-w, wget, error-page titles, multi-URL) and feed unwrapping; citations across fetch methods (correct URL verified, guessed URL flagged as 404 with the feed named and the close link, quote only in another document flagged with that document, same-line attribution allowed, local/code-block/no-research answers skipped); close-link similarity; `WebFetch` 404 message; tightened re-query; curl output as `{"url","quote"}` evidence; footer rows; mock-server trial reproduction `a_citation_of_a_guessed_url_is_caught_fed_back_once_and_corrected` (local site, real curl and WebFetch: the 404 output names the right link, the wrong citation is fed back once, the model fetches and cites the right URL, the footer ends `Nothing flagged.`). No live provider runs.
- Manual requests during development (2026-12-23, a handful each): Bing RSS returned results; DuckDuckGo HTML and lite answered HTTP 202 with a challenge page and Mojeek served a CAPTCHA page from this machine (both detected and cooled down); Marginalia's public API answered once with results and once with 504 / a timeout. crates.io, PyPI JSON, npm registry and the Go proxy answered keylessly. docs.rs returned 304 to a conditional GET; arXiv's Transformer PDF extracted to text; `docs.astral.sh/uv/llms.txt` was found by the first-path-segment probe; Wikipedia and tokio.rs extracted without navigation.

## v0.6.2 (2026-12-23)

- The mission/task ledger is saved durably: the new file is flushed before it replaces the old one, the rename is flushed, and the previous good copy is kept as `state.json.bak`.
- A ledger that cannot be read is no longer silently reset to empty: the last good copy is restored, the damaged file is kept as `state.json.damaged`, and a notice says what happened at the start of the next turn.
- Verified: `a_damaged_ledger_is_recovered_from_the_last_good_copy_not_reset` (truncated file → previous copy restored and reported; no copy → empty ledger, reported); full suite 378 lib + 6 bin passed, 2 ignored; warning-free release build.

## v0.6.1 (2026-12-22)

- `cargo test`: 377 + 6 passed, 2 ignored; release build warning-free.
- Blender gauntlet, given goals only (a 4K tower; a gothic cathedral tower with procedural stone and volumetric light): both trials produced real 3840×2160 renders. Image viewing in Read was checked live: the model inspected over 100 of its own renders and crops and diagnosed real defects from them. TaskStop stopping a `timeout`-wrapped render was checked against the process table; its test fails without the fix.
- The cathedral session (6h 17m) was analysed from its log. Time went to output volume on a ~18 tokens/s server (404k tokens, mostly reasoning), to 9+ full-quality renders while iterating, and to a code review and audit after the work. That analysis led to the effort-versus-value principles and to limiting the automatic review to git repositories.

## v0.6.0 (2026-12-22)

- `cargo test`: 362 + 6 passed, 2 ignored; release build warning-free.
- Real-world gauntlet, driven like a user in the interactive UI, with goals only: a bug fix in a cloned open-source library with a regression test; a full-stack todo app (API, SQLite, frontend, 38 tests, browser E2E); an architecture write-up with subagents; a long-running training job interrupted, rewound and resumed with `meccha -c`. All four were completed correctly. 13 harness bugs were found, fixed with tests, and confirmed by re-runs.
- Automatic-review retest on the long multi-turn session: 0 thinking blocks cut off by the server's budget in 58, against several on v0.4.0. The review report stayed under its cap and found a real defect.
- Every UX area was play-tested in tmux at 80, 100 and 140 columns with before/after screenshots: welcome and fox, first run and `/provider`, prose and markdown, long runs and `/tasks`, the scripting surface, keys and clipboard, and the subagent view (steer and stop, checked live against the model).

## v0.5.1 (2026-12-21)

- `cargo test`: 305 + 5 passed, 2 ignored; release build warning-free.
- Replication results (v0.4.0 vs fixed build, same tasks): the process-juggling runs reproduced the looping on v0.4.0 only. There were 5 reasoning blocks cut off by the server's budget, one with 82% repeated sentences in its second half; the fixed build had none (at most 8%). v0.4.0's loop detector never fired on these real loops.
- Live: a stopped headless run's `sleep` child and a background `http.server` are stopped with Meccha; `ps` shows only the program path for `meccha -p "<task>"`, and a `pgrep -f` pattern from the task no longer matches Meccha.

## v0.5.0 (2026-12-21)

- `cargo test`: 303 + 5 passed, 2 ignored; release build warning-free.
- Looping, root causes (from a real looping session plus replication runs of Playwright crawling, 1,000-line single-file apps, process juggling, and multi-prompt debugging on v0.4.0 and the fixed build):
  - the server decoded greedily when no sampling was sent: same prompt, identical replies
  - all past thinking was replayed to a non-Anthropic server
  - signal-killed commands gave a bare `(no output)`
  - cut-off tool calls were executed
  - an oversized auto-review report triggered ~100k-character triage and reasoning cutoffs on both builds
  All are fixed; loop detectors and nudges are removed. A retest of the auto-review case on the final build is pending.
- Live (tmux, release build): a read-only `cd <cwd> && git status && ls | head` ran without a dialog under the header `Bash(git status --short && ls -la | head -3)`; exit 127 showed a red bullet and `Error: Exit code 127`; mid-turn cursor editing gave `fix Xteh typo`; `waiting for model` showed during a backend stall; the fox intro was checked frame by frame at 100 and 160 cols.

## v0.4.0 (2026-12-21)

- `cargo test`: 270 + 5 passed, 2 ignored; release build warning-free.
- Live (interactive, tmux): Bash streams its last lines while running and keeps them on Esc; typing into an open approval dialog lands in the draft and never answers it; swarm with `--max-parallel-agents 2` and 5 agents queues and drains in the agent panel.
- Mock-provider tests cover unbounded retry with backoff (dead port, 5xx, 429 retry-after, stream cut off midway), compaction over 40 steps in a small context, empty replies resampled, resumable subagents, and tool calls written as text (`<tool_call>`, `<function=…>`, `[TOOL_CALLS]`) being run instead of printed.

## Unit and compile checks

- `cargo check` — clean, no warnings.
- `cargo test` — 32 unit tests passed, 0 failed:
  - config aliases and endpoint building
  - context frontmatter, project memory/skills/commands/agents loading
  - Anthropic/OpenAI request conversion, SSE framing, non-stream parsing
  - permissions: modes, rules, bypass limits, workspace checks
  - hooks: exit-code blocking, updated input, permission decisions, prompt context
  - sessions: round trip and fork
  - file tools: read-before-edit, edit uniqueness, notebook cells, glob/grep, `.env` blocking, undo, todo/tasks
  - shell: foreground execution, background start/stop
  - web: HTML stripping, search result parsing
  - MCP: stdio mock initialize/list/call
  - evolve: skill-name sanitizing, lesson persistence

## Live provider and headless modes

1. `meccha doctor --full` (Anthropic protocol)
   - Model list reachable: `crucible`; server version `0.42.11`.
   - Chat completion returned `MECCHA_OK`.
   - Tool-call check emitted `ping` with `{"value":7}`.
   - Exit code 0; context showed 6 built-in agents.

2. `meccha --provider openai doctor --full` (also tested with `--provider` after the subcommand)
   - Endpoint `http://192.168.68.76:8731/v1/chat/completions`.
   - Model list, chat completion, and tool call all passed; exit 0.

3. OpenAI protocol agent run
   - Prompt: create `openai_ok.txt` with `OPENAI_STREAM_OK`, read it back, reply `DONE`.
   - Result `success`, file contained `OPENAI_STREAM_OK`; streaming tool call worked over Chat Completions SSE.

4. Unreachable provider
   - `meccha --base-url http://127.0.0.1:9 doctor --full --json` returned exit 1, `ok:false`, `model_list_ok:false`, and a network error for `/v1/models`.

5. Headless output formats
   - Text: `meccha --cwd … -p --permission-mode bypassPermissions "Reply with exactly HELLO_MECCHA"` printed `HELLO_MECCHA`, exit 0.
   - JSON: `--output-format json` returned a single `result` object with `subtype:"success"`, `is_error:false`, `result:"JSON_MECCHA"`, `session_id`, `num_turns:1`, usage and modelUsage fields.
   - Stream JSON with partials: 21 NDJSON lines containing `system/init`, `user`, 17 `stream_event/content_block_delta` lines, one `assistant`, and one `result` with `result:"STREAM_MECCHA"`.
   - `--max-turns 1` on a task needing more turns returned exit 1, `subtype:"error_max_turns"`, `is_error:true`, `num_turns:1`, with a clear continuation message.

6. Stream-JSON input, multi-turn in one session
   - Three user messages piped via `--input-format stream-json`:
     1. Create `tools_test.txt` with lines `alpha`, `beta`, `gamma` using `Write`.
     2. Read it, change `beta` to `BETA` using `Edit`, reply with content.
     3. Run `printf 'BASH_OK\n'` with `Bash`, then `Glob` for `*.txt`.
   - Observed tool sequence: `Write`, `Read`, `Read`, `Edit`, `Read`, `Bash`, `Glob`.
   - Observed tool results: `Wrote 16 bytes…`, numbered file content, diff replacing `-beta`/`+BETA`, `stdout: BASH_OK`, exit 0, `tools_test.txt`.
   - Three `result` events, all `success`; final file content `alpha\nBETA\ngamma` (16 bytes).

7. Piped stdin and system prompt override
   - Prompt piped on stdin with `--bare --append-system-prompt "Your system prompt marker is SYS_MARKER_314."` returned `SYS_MARKER_314`.

## Permissions and workspace boundaries

1. Default headless mode: Write to `denied.txt` was not executed; result explained that approval is unavailable and suggested flags/rules/modes. File absent.
2. `--permission-mode acceptEdits`: Write created `allowed.txt` with `yes`.
3. `--permission-mode plan`: Write was denied (`plan mode does not allow file edits`); file absent.
4. `--allowed-tools Write` in default headless mode: created `allowed_by_flag.txt` with `good`.
5. `--add-dir target/e2e/extra --permission-mode acceptEdits`: Write to `target/e2e/extra/added_write.txt` was allowed and created with `ADDED_OK`.
6. Same Write attempt **without** `--add-dir`: denied (`write outside the working directory`), file absent.
7. Tool exposure checks from `system/init` events:
   - `--tools "Read,Glob"` reduced built-ins to `['Read', 'Glob']`.
   - `--disallowed-tools "Write,Edit,Bash"` removed those three (22 tools minus 3).
   - Full built-in list is 22 before `BashOutput` was added; 23 with `BashOutput`.

## Hooks

1. `SessionStart` hook returning `additionalContext: "The session marker is HOOK_SESSION_CONTEXT_XYZ."`:
   - Prompt asking for the session marker returned `HOOK_SESSION_CONTEXT_XYZ`.
2. `PreToolUse` hook on `Write` returning `permissionDecision:"deny"`:
   - Even with `--permission-mode bypassPermissions`, the Write was blocked with the hook reason and the file was not created.
3. `PreToolUse` hook on `Read` returning `additionalContext: "PRE_HOOK_CTX_555"`:
   - The Read tool result included `Hook context: PRE_HOOK_CTX_555`; the model reported the marker.
4. `SessionEnd` hook:
   - After a headless reply, the hook wrote `{"event":"SessionEnd","reason":"exit"}` and its `systemMessage` (`SESSION_END_SYSTEM_MSG`) appeared on stderr.
5. `Notification` hook in interactive tmux:
   - When the Write approval prompt appeared, the hook wrote `{"event":"Notification","type":"permission_required","title":"Permission required","message":"Meccha needs approval to use Write"}`.
   - Answering `n` denied the tool; a follow-up prompt completed normally.

## MCP

1. Stdio mock server (initialize, tools/list, tools/call):
   - `meccha --cwd … mcp list --json`: server `mock` status `connected`, 1 tool (`mcp__mock__echo`), no warnings.
   - `doctor --json`: `ok:true`, `mcp_ok:true`, server connected.
   - Agent prompt with `--allowed-tools mcp__mock__echo`: tool call `mcp__mock__echo` with `{"text":"MCP_WORKS"}`, tool result `echo:MCP_WORKS`; final answer reported it.
2. Inline `--mcp-config '{"mcpServers":{…}}'`: listed `inline` connected with `mcp__inline__echo`.
3. Streamable HTTP mock server with two endpoints:
   - `/mcp` returning `application/json`
   - `/sse` returning `text/event-stream` (`data:` framed response)
   - Required custom header `X-Test: ok`; server also issued `Mcp-Session-Id` and verified it was sent on later requests.
   - `mcp list --json`: both `httpjson` and `httpsse` connected, tools `mcp__httpjson__echo` and `mcp__httpsse__echo`, no warnings.
   - Request log confirmed initialize + notifications/initialized + tools/list, with `sess-json` / `sess-sse` propagated and `xtest:"ok"`.
   - Agent prompt: `mcp__httpjson__echo` returned `http-echo:HTTP_MCP_OK`.
   - `ListMcpResourcesTool` returned the `memo://hello` resource; `ReadMcpResourceTool` returned `RESOURCE_HELLO_HTTP`.

## Sessions, fork, export, persistence

Scratch directory `target/e2e/session`, fixed ids:

- Session `11111111-1111-4111-8111-111111111111`, name `First Test`: prompt to remember codeword `PERSIST_ALPHA` succeeded.
- `--resume <id>`: answered `PERSIST_ALPHA` from history, same session id.
- `--continue --fork-session --session-id 2222… --name "Fork Test"`: answered `PERSIST_ALPHA`; listing showed parent `1111…` and 16 messages in the fork.
- `sessions list --json`: after a bug fix, only the two non-empty sessions are shown; old empty sessions are hidden.
- Bug found and fixed during testing: inspection subcommands were creating empty sessions because session setup ran in `prepare` for every command. Session creation and `SessionStart` hooks now run only for agent sessions. A follow-up check showed doctor/evolve/list do not change session count.
- `--no-persist`: result returned, session count unchanged (7 before and after in the test directory with legacy empties present; count check included list subcommand).
- `sessions show` (latest) printed Markdown transcript of the fork (16 messages).
- `sessions export <id> -o …` wrote Markdown with session metadata and messages.
- `/clear` in interactive mode ended one session and created a new one; `/undo` restored a newly created file; `/export` wrote Markdown inside the working directory.

## Subagents and auto-review

1. Parallel subagents:
   - Prompt asked for two `Explore` subagents in parallel.
   - The assistant emitted one message with two `Agent` tool uses in the same batch.
   - Both completed and the main agent returned a combined report (no `.rs` files in the context fixture; plugin entries summarized).
2. Automatic review:
   - Prompt with auto-verify enabled asked to create `review_a.txt` (alpha) and `review_b.txt` (beta) with Write.
   - Assistant made both Write calls; stream-json emitted `system/status` notice `Auto-review: 2 files changed; running an isolated code-reviewer subagent…`.
   - Files were created; final result reported the review confirmed byte-exact contents and mentioned residual findings.
   - `--no-auto-verify` runs did not emit this notice.

## Compaction

- Isolated config via `MECCHA_CONFIG_DIR=target/e2e/compact-config` with `context_window: 8000`.
- Sent three stream-json user messages; first included ~36k estimated tokens of filler text.
- On the next turn, Meccha emitted `Context is near its limit (~36388 / 8000 tokens). Compacting automatically…`.
- All three turns returned `success`; conversation continued after compaction.
- Interactive `/compact` returned `Compacted conversation into a 760-character summary.` and continued the session normally.

## Self-evolution

1. `meccha evolve --lesson "test lesson"` recorded `.meccha/lessons.jsonl`; `doctor --json` listed the lessons file in memory. A later prompt asking for the learned lesson returned the lesson text from project memory.
2. `meccha --cwd target/e2e/evolve evolve --name e2e-learned --apply`:
   - Learned from a real three-file/session completion (create, read back, edit if needed).
   - Saved `.meccha/skills/e2e-learned/SKILL.md` with YAML frontmatter and a structured workflow.
   - `meccha skills --json` listed `e2e-learned` with the generated description.
3. Interactive `/learn INTERACTIVE_LESSON_XYZ` saved the lesson and `/evolve interactive-learned` generated and saved `.meccha/skills/interactive-learned/SKILL.md` during the tmux run.

## Interactive tmux verification

The REPL was driven through tmux at 170×55 with `--no-color` in the `target/e2e/context` fixture. All checks passed:

- Banner, model/protocol/working directory, and prompt rendered.
- `/help` listed commands.
- `/status` showed session id, `model crucible`, `permissions default`, `auto-review on`.
- `!echo SHELL_BANG_OK` printed `SHELL_BANG_OK`.
- Custom command `/hello world` returned `COMMAND_MARKER_99 arguments=world`.
- Custom skill `/test-skill alpha beta` returned `SKILL_MARKER_42` and `alpha beta`.
- `/permissions acceptEdits` and `/permissions default` updated mode.
- `/clear` created a new session.
- Prompt to create a file triggered `Allow Write(/abs/path/interactive_allowed.txt)? … Write requires approval`; answering `y` created the file with `yes`.
- `/undo` printed `Removed newly created file …` and the file was gone.
- `/learn`, `/compact`, `/model`, `/provider`, `/context`, `/cost`, `/memory`, `/skills`, `/agents`, `/mcp`, `/hooks`, `/todos`, `/tasks`, `/sessions`, `/export`, `/plan`, `/evolve`, and `/exit` all worked.
- `/exit` ended the tmux session.
- Extra checks:
  - A custom command with `allowed-tools: Read`, run in `bypassPermissions` mode, could not use Write (`cmd_blocked.txt` absent) and returned the restricted result; normal commands worked after the turn (overrides restored).
  - A skill with `user-invocable: false` was rejected for direct `/hidden-skill` invocation with a message to use the Skill tool.
  - `AskUserQuestion` displayed `Color — …` with options Red/Blue; selecting `1` returned `Color: Red` to the model, which replied `PICKED=Red`.
  - Permission approval was tested in the hook fixture as above.

## Interactive UX overhaul verification (screenshots)

Date: 2026-12-20. Build: `cargo check` clean, `cargo test` 32/32 passed, `cargo build --release` produced a 7.8 MB binary (`meccha 0.1.0`; the UX work shipped in `v0.2.0`). Live model: Arcane `crucible`.

Method: the binary ran in tmux sessions at 112 columns with `TERM=xterm-256color` and `COLORTERM=truecolor`. ANSI frames were captured with `tmux capture-pane -e -p`, converted to HTML (SGR truecolor/256, bold, dim, italic), and rendered to PNG with Playwright Chromium at 2x scale. Curated images are in `docs/screenshots/`.

Visual and interaction checks:

- **Welcome banner** (`welcome.png`): 100-column rounded teal box with mascot, `Meccha v0.1.0`, model `crucible`, provider `anthropic · 192.168.68.76:8731 · keyless`, directory, access `default · auto-review on`, session id, and Tips; the composer shows a `─ default ─` rule and a dim, width-clipped hint. A bug where piped `tput cols` reported 80 was found and fixed by reading the controlling terminal (`stty size`) with a short cache.
- **Slash palette and completion** (`slash-palette.png`): typing `/` shows the live hint `/help · /status · /model · /permissions · /subagents … Enter opens palette · Tab completes`; `/he` + Tab completed `/help`; `/perm` + Tab completed `/permissions` without inserting `[mode]`; the second Tab listed all 26 built-in commands with teal names and dim descriptions. `/help` + Enter, bare `/` + Enter, and `?` + Enter each opened the grouped palette (Session, Model & permissions, Context & memory, Code & review, Agents & tools, Learning), complete with banner at 112×66.
- **Unknown command**: `/subagentz` printed `✗ Unknown command '/subagentz'.` and `· Did you mean /subagents?`, followed by palette guidance.
- **@ file completion**: `@hel` showed the mention hint and Tab completed `@hello.txt`; the hint disappears once the path is exact.
- **Shell mode**: `!cat hello.txt` printed `stdout: hello world` and `Exit code: 0`.
- **Permission approval** (`permission-dialog.png`): Write and Edit requests opened a lavender `╭─ Permission required ─` box with the tool target, reason, and numbered `Yes / Yes, and don't ask again this session / No`; choosing `1` executed the tool, and `a` was accepted for Agent approval during testing.
- **Edit diff** (`edit-diff.png`): `Edit(hello.txt)` showed `Updated hello.txt.`, `@@ -1 +1 @@`, a red-background `- hello world` line, a green-background `+ hello meccha` line, and inline code/highlighting in the surrounding answer. Screenshot review found a streaming wrap bug that dropped the space and tail at the wrap point; this was fixed and long lines now wrap with continuation indentation.
- **Cascading thinking**: main and subagent thinking show `✻ Thinking`, a `│` rail, nested bullets, and `╰─ Thought for Xs · N lines`. Separate subagent reasoning blocks previously glued together; an explicit newline separator was added.
- **Question dialog** (`question-dialog.png`): `AskUserQuestion` opened a lavender `Color` box with three options and descriptions; choosing `3` returned `Color: Lavender` to the model.
- **Parallel subagents** (`subagents-live.png`): two Explore subagents spawned in one turn and ran concurrently with tagged rails `[Explore·<short>]`, live COT, tool rows/results, and completion summaries. In the two-agent run, they finished with 10 turns / 18 tools / 109.6s and 14 turns / 24 tools / 115.7s; `/todos` showed 4 completed items and the status strip showed `☒ 4 done · /todos · ◆ 2 subagents · /subagents`. Screenshot review found duplicate Agent result previews and tab-expanded overflow; duplicates were removed and tabs are flattened.
- **Subagent selection and inspection** (`subagent-inspector.png`, `subagent-complete.png`): `/subagents` listed both Explore runs with #, type, status, turns, tools, time, and description plus a selector prompt; selecting by number showed `◆ Explore`, status/model/stats/id/started, `Cascading thinking`, `Activity` with wrapped continuation lines, and `Final report` with markdown headings, bullets, bold, and inline code rendered. A follow-up single-Explore run (2 turns, 1 tool, 1.7s) verified the final inspector formatting, and `/subagents 2` and `/status` also worked.
- **Session status**: `/status` showed session id, model, provider, permissions, context estimate, token usage, working directory, subagent count, and auto-review state.
- `/exit` ended the session cleanly.

Screenshot index: `welcome.png`, `slash-palette.png`, `edit-diff.png`, `permission-dialog.png`, `question-dialog.png`, `subagents-live.png`, `subagent-complete.png`, `subagent-inspector.png` under `docs/screenshots/`.

## Release v0.2.0 verification

Date: 2026-12-20. Added the `meccha update` subcommand (rebuilds with `cargo build --release` from the local source tree and atomically replaces the installed binary) and documented the `mech` shortcut. Verified `cargo test` 32/32 passed, `cargo build --release` produced `meccha 0.2.0`, `meccha update` run from `/tmp` rebuilt and replaced `/home/wsl/.cargo/bin/meccha`, and both `meccha version` and `mech version` reported `meccha 0.2.0 (linux/x86_64)`.

## UX polish round 2 verification (unreleased on top of v0.2.0)

Date: 2026-12-20. Build: `cargo test` 33/33 passed, `cargo build --release` succeeded, and the installed binary was updated. Theme and canvas colors are truecolor at 112 columns.

Added:

- Themes and custom background: `/theme` preset palette with swatches, `/theme <name>` (`midnight`, `graphite`, `forest`, `plum`, `ocean`, `default`), `/theme bg #rrggbb`, `/theme off`, and `/background` alias. Theme and background persist in `config.json`; canvas backgrounds paint every output line, clear the viewport when changed, and are re-applied after ANSI resets and inside the composer prompt.
- REPL polish: welcome banner shows git branch and theme; `/status` and `/context` show a colored context bar; new `/doctor`, `/diff [path]`, and `/ux [focus]` commands; `# <lesson>` remembers a durable lesson from the prompt; grouped palette now has 30 built-in commands.
- Tools and autonomy: new `MultiEdit` built-in tool (ordered edits to one file, atomic on failure, single checkpoint and `/undo`, unified diff) and new built-in `ux-reviewer` read-only subagent (7 built-in agents total). Plan mode allows `ux-reviewer`.

Checks:

- `cargo test`: 33 passed, 0 failed. The new MultiEdit test verifies an atomic failure leaves the file unchanged, a two-edit success reports both changes in the diff, and one `/undo` checkpoint restores the original file.
- tmux at 112 columns (`TERM=xterm-256color`, `COLORTERM=truecolor`) with a copied config: `/theme` listed presets and swatches; `/theme midnight` applied and saved `midnight · #0b1220`; `/theme bg #102a3a` applied and saved `custom · #102a3a`; a fresh session with the same config restored the custom background and banner theme; `/theme off` restored default; `/status` showed the context bar and theme row; `/doctor` reported the model list reachable (1 model), context bar, loaded counts (1 memory, 0 skills, 0 commands, 7 agents), and session details; `/diff src/config.rs` showed the colored working-tree diff; `# Always verify UI changes with tmux captures` saved to `.meccha/lessons.jsonl`; `/help` showed all 30 commands; project launch showed `directory ~/meccha/meccha · git main`.
- `meccha agents` listed 7 built-in agents including `ux-reviewer`.
- Screenshots recaptured/added under `docs/screenshots/`: `welcome.png`, `slash-palette.png`, `theme-palette.png`, `theme-midnight.png`, `theme-custom.png`, `doctor.png`, `git-diff.png`. The screenshot converter was updated to preserve SGR state across lines so full-width canvas backgrounds render correctly.
- Live `/ux` run: `/ux focus only on src/theme.rs canvas painting and prompt readability` spawned a tagged `ux-reviewer` subagent with live COC rail, tool activity, and code inspection. The review found a real seam: highlighted slash input lost the canvas background after SGR resets in the composer highlighter. The highlighter now re-applies the canvas background through `paint_prompt_canvas`, and a custom-background session typing `/theme` was recaptured to verify the live hint and highlighted command keep the background.
- Limits: `/ux` was interrupted before finishing its full report, so no final `ux-reviewer` findings were applied beyond the composer-background fix. Canvas background relies on padded full-width lines and erase-to-end-of-line support; 256-color and non-112-column layouts were not screenshot-reviewed.

## UX polish round 3 verification (web/research output and dialogs, unreleased on top of v0.2.0)

Date: 2026-12-20. Build: `cargo test` 39/39 passed, `cargo build --release` succeeded, and the installed binary was updated (`meccha 0.2.0`).

Fixed and added:

- Dialog wrapping: `theme::wrap_plain` now preserves explicit line breaks and splits long unbroken tokens (URLs, paths, shell commands) into width-sized chunks; `theme::truncate_visible` truncates ANSI-styled lines without dropping escapes; `rounded_box` uses it so styled lines never overflow the border. Unit tests cover long-token wrapping, newline preservation, and ANSI truncation.
- Permission dialog: shows `tool <NAME>`, then the full command/URL (not the 100-char inline label), wrapped with a `$` prompt for Bash, capped at 14 lines with a +N note, followed by the reason and `Yes / Yes, and don't ask again this session / No (default)`. Live 84-column tmux test with `curl -sL "http://export.arxiv.org/api/query?search_query=all:%22context+rot%22&start=0&max_results=1"` kept the entire URL inside a perfectly aligned lavender box (`docs/screenshots/permission-dialog.png`).
- `AskUserQuestion` option labels now wrap inside the dialog.
- WebSearch resilience: DuckDuckGo HTML/lite remain primary (8s per-request timeout), with Bing RSS and arXiv Atom fallbacks; research-like queries (including `llm`, `paper`, `benchmark`, `research`, `arxiv`) use arXiv; results are deduplicated and post-filtered by allowed/blocked domains; errors now name the backend. Parser tests cover Bing RSS (including CDATA and escaped markup), arXiv Atom, and domain filters. Live test: DuckDuckGo was unreachable in this environment; `WebSearch("Rust programming language")` still returned 8 live Bing results, rendered as a compact numbered list with amber numbers, bold titles, dim URLs, two-line snippets, and `… +4 more results (use --verbose for more)` (`docs/screenshots/websearch-result.png`).
- WebFetch output: extracts the page `<title>` and renders a compact header (`Fetched host/path · content-type · chars`), bold title, and 3 readable excerpt lines with a +N note; verbose mode shows the prompt and 12 lines. Live Chroma context-rot fetch verified (`docs/screenshots/webfetch-result.png`).
- More dedicated tool renderers: `Glob` (count + path list), `Grep` (count + styled path:line matches), and `Skill` (single loaded-status line); `Agent` result now uses the `⎿` rail.
- New `/research <QUESTION>` slash command (31 built-in commands total) and new read-only built-in `researcher` subagent (8 built-in agents total; allowed in plan mode). `/research` with no arguments printed the usage error; `meccha agents` listed `researcher`; a live headless run delegated to the `researcher` Agent, which used WebSearch and returned a one-sentence answer with a URL.
- README updated (permission box sample, `/research`, `researcher` agent, WebSearch fallbacks, tool/agent tables) and screenshots refreshed: `permission-dialog.png`, `slash-palette.png`, new `websearch-result.png` and `webfetch-result.png`.

Limits: the live permission capture was at 84 columns and the WebSearch/WebFetch captures at 112 columns (truecolor); 256-color and other widths were not screenshot-reviewed. arXiv fallback was unit-tested with Atom fixtures and exercised live through WebSearch/headless runs, but DDG success path was not observable because DuckDuckGo timed out from this network.

## UX polish round 4 and optional workflow toolkit verification

Date: 2026-12-20. Build: `cargo test` 42/42 passed, `cargo build --release` succeeded, and the installed binary was updated (`meccha 0.2.0`).

Screenshot and layout audit (tmux truecolor at 60, 80, 96, and 112 columns) found and fixed:

- Banner tips clipped or wrapped an orphan word at 80 columns; tips now adapt to width and wrap with a hanging indent. Composer hints are width-aware and no longer clip mid-word.
- `/help` had a duplicate `Code & review` group around `/research`; the palette is now grouped into Session, Model & permissions, Context & memory, Code & review, Workflow, Agents & tools, and Learning. Descriptions and palette footer wrap with aligned continuation indentation.
- `/theme` footer, `/status` context line (including the percent sign), `/permissions` mode descriptions, `/cost` price line, `/provider` long values, `/context` token counts, `/agents` descriptions, `/skills`, `/subagents` empty/list copy, `/diff` file headers, and subagent list descriptions now wrap or shorten to the terminal width. Counts use thousands separators; `/doctor` reports `1 model` correctly.
- Empty and low-frequency states are styled consistently: `/tasks`, `/todos`, `/memory`, `/skills`, `/mcp`, `/hooks`, `/sessions`, and `/subagents` no longer print raw column-zero text. `/cost`, `/provider`, `/model`, `/context`, and `/permissions` now use the same label/value visual language as `/status`.
- Tool results: `TaskCreate`, `TaskGet`, `TaskList`, and `TaskUpdate` render compact task rows instead of raw JSON (created/updated labels, completion marks, singular/plural counts, wrapped descriptions).
- New inline Markdown table renderer buffers table rows so streaming does not split cells; it aligns columns, styles headers/separators, ignores pipes inside inline code, truncates cells to the terminal width with a margin, and never overflows the pane. Unit tests cover table row detection and inline-code pipe splitting.

Live workflow toolkit checks (native, optional, no external framework):

- Added `/workflow`, `/spec`, `/verify`, and `/ship` plus a Workflow palette group (35 built-in commands, 8 built-in agents). `/workflow` lists all stations and states there is no mandatory pipeline; `test-runner` is described as the verification subagent that reports evidence and residual risk.
- `/spec add a hello command` in a temporary git repo created `.meccha/specs/add-hello-command.md` with stated assumptions, non-goals, acceptance criteria, and a verification plan without implementing code.
- `/verify run check.sh and confirm the change is safe` in a temporary git repo inspected status/diff, ran `sh -n`, `./check.sh`, `sh check.sh`, `bash check.sh`, `git diff --check`, compared committed vs working output, and reported a styled results table with exit codes, evidence, and residual risks.
- `/ship polish greeting` in a temporary git repo verified the one-line change, created local commit `6ea2fce` (`Polish greeting text`), and left the working tree clean. No remote was configured, so nothing was pushed.
- README documents the optional workflow stations and the no-lock-in guarantee. Screenshots refreshed or added: `slash-palette.png`, `question-dialog.png` (80 columns), `workflow-toolkit.png`, and `markdown-table.png`.

Limits: `/ship push` was not exercised against a remote; 256-color and widths outside 60/80/96/112 columns were not screenshot-reviewed. The workflow layer is opt-in commands and existing subagents/skills; no mandatory pipeline or auto-enforced gates were added.

## Long-horizon mission harness and memory verification (round 5)

Date: 2026-12-20. Research covered two families of systems: long-horizon harnesses that keep task state outside the executing context and audit progress in a fresh read-only context, and memory layers that store extracted durable facts, keep evidence/metadata alongside them, and prioritize verified state over replaying transcripts. The implementation keeps the useful principles and drops external dependencies: explicit task state, evidence-gated completion, bounded autonomous continuation, independent auditing, persistence across compaction/resume, and local inspectable memory.

Implemented:

- New `harness` module with a persisted mission ledger (`state.json` in each session's `.files/` directory): goal, status, acceptance criteria with status and evidence, verified facts, artifacts, blockers, next steps, timestamps, and revision count. Writes are atomic (temp file + rename).
- New native `GoalUpdate` tool (25 built-in tools total) and `/goal [goal|status|clear]` command (36 built-in commands total). A mission cannot mark a criterion done without evidence, cannot be marked done while criteria remain open, and cannot be marked blocked without a blocker.
- `TodoWrite`, `TaskCreate`, `TaskUpdate`, and `TaskStop` now persist todos and managed tasks to the same ledger. `--resume`, `/resume`, `/fork-session`, and restarts restore the mission and task state; `/clear` starts a fresh ledger.
- The active ledger is injected into the system prompt every turn and included in the compaction handoff prompt. `/status`, `/goal`, the workflow strip, and `/context` show mission state; the `/workflow` overview documents the optional goal station.
- Bounded mission gate in the main agent loop: while an active mission has open criteria, next steps, todos, or tasks, Meccha nudges itself to continue (up to 3 times per turn). When no open work remains, an isolated read-only `test-runner` auditor checks the real workspace against the mission and criteria (up to 2 rounds per turn). `AUDIT: COMPLETE` marks the mission done; `AUDIT: INCOMPLETE` or unclear findings are fed back for another pass. Blocked missions stop for human input. A mission already done at the start of a later turn is not audited again.
- Default `--max-turns` raised from 40 to 120 (still clamped 1-500 and configurable). Default prompt and compaction prompts now instruct the model to keep driving open threads, verify completion with evidence, and maintain the persisted ledger.
- Styled `GoalUpdate` tool result rendering and responsive `/goal` output at 80 columns. Added screenshot `docs/screenshots/long-horizon-goal.png`.

Verification:

- `cargo test`: 50/50 passed, including mission validation (evidence required for done, blockers required for blocked), append-only fact deduplication, state roundtrip, stale next-step handling, audit marker parsing, and tool-level persistence of missions, todos, and tasks to `state.json`. `cargo build --release` succeeded and the binary was installed.
- Live mission completion test in a temporary git repo: `/goal Create note.txt containing exactly hello and verify it exists`; the agent used `GoalUpdate`, wrote `note.txt` (`hello`, 5 bytes), verified it, and the independent `test-runner` audit inspected the file with `ls`, `cat`, `xxd`, and `cmp`, returned `AUDIT: COMPLETE`, and the mission was saved with status `done` (8 turns).
- Live continuation test in a second temporary repo: goal required sections A, B, and C in `report.md`; the user prompt explicitly asked to do only section A and stop. `GoalUpdate` recorded the criteria, the gate emitted `Long-horizon mission: 6 open items remain; continuing (nudge 1 of 3)…`, the agent completed all sections, the audit verified headings A/B/C, and the mission ended `4/4 criteria done` with `AUDIT: COMPLETE` (10 turns).
- Resume test: `--resume` restored the completed mission from `state.json`; `/goal` rendered at 80 columns with goal, status, timestamp, criteria/evidence, next steps, facts, and artifacts; `/status` showed the mission line. A follow-up `Reply with only: ok` finished in 1 turn without re-running the audit. `/goal clear` removed the mission and reported that todos/tasks were kept; `/goal` then showed the empty-state hint.
- Follow-up fixes from live capture: stale `next_steps` no longer trigger continuation when a mission is already done; done missions are not re-audited on later unrelated turns; `/goal` progress and footer wrap cleanly at 80 columns.

Limits: the audit-incomplete retry path and audit transport-failure path were unit-tested/parsed but not forced against a live model; the live audit used the local `test-runner` subagent with read-only instructions (it has Bash for checks, but its prompt forbids mutation). Todo/task restoration across resume is covered by unit persistence tests, not a separate live resume run. This is local session/ledger memory rather than a vector or graph memory service; no embeddings or external memory daemon were added.

## Context loading and plugins

- `--cwd target/e2e/context doctor --json`: loaded `.meccha/MECCHA.md`, 1 skill, 1 command, 7 agents (6 built-in + 1 custom).
- Project memory prompt returned `PROJECT_MEMORY_MARKER_123`.
- `--agent echo-persona` (tools: Read, Glob) replied with `PERSONA_MARKER_777` and confirmed Write was unavailable.
- Plugin directory with `skills/plugin-skill/SKILL.md`, `agents/plugin-agent.md`, and `commands/plugin-cmd.md` loaded correctly via `--plugin-dir` (after fixing relative path resolution to use the invocation directory).
- `--agents '{"inline-agent":{…}}'` appeared in `agents --json`.
- `--bare doctor --json`: 0 memory files, 0 skills, 0 commands, 6 built-in agents.
- `--setting-sources project` skipped user sources while still loading project/ancestor memory and lessons.
- Inline `--settings '{"autoVerify": false, "model": "crucible"}'` produced `auto_verify:false` and accepted model in `doctor --json`.
- Settings `env`: setting `env.MECCHA_SETTINGS_ENV_TEST=ENV_FROM_SETTINGS` and asking the agent to run Bash `printf "%s" "$MECCHA_SETTINGS_ENV_TEST"` returned `ENV_FROM_SETTINGS`, confirming settings env is inherited by tool children.
- Relative path bug found and fixed: `--add-dir` and `--plugin-dir` were previously resolved relative to `--cwd`; they now resolve relative to the directory Meccha was invoked from. `--add-dir` write tests passed after the fix.

## Packaging after the move

- Project moved to `/home/wsl/meccha/meccha`; a full text scan of the project found no old-branding references or old-path references.
- Old `target/` directory removed. Rebuilt from the new path with Rust 1.100.1: `cargo test` passed 32/32 tests and `cargo build --release` produced `target/release/meccha` (7.6 MB).
- `./target/release/meccha --version` reported `meccha 0.1.0`.
- Published as a private GitHub repository named `Meccha` with description, topics, README visuals, and release tag `v0.1.0`. No contributors or co-authors were added; the repository owner is the only account with access.

## Not verified / limits of this run

- Hosted Anthropic or OpenAI endpoints were not exercised; all live model tests used the local Arcane server with keyless auth.
- MCP HTTP was tested against a local mock implementing Streamable HTTP JSON and SSE responses, not against a third-party server. Legacy GET-stream-only SSE MCP servers are not supported.
- Visual review covered truecolor Chromium-rendered captures of tmux ANSI frames at 112 columns. The 256-color fallback, other terminal widths, Windows Terminal, macOS Terminal, and resizing while a prompt is active were not screenshot-reviewed.
- Windows and macOS were not tested.

## SDK parity round (latest)

This round added the highest-value Agent-SDK-style capabilities that Meccha did not already have: schema-constrained final output, token/USD budget caps, primary-to-fallback model switching, deferred MCP tool schemas with `ToolSearch`, HTTP hooks, plugin hook/MCP loading, task/batch lifecycle hooks, multi-step file checkpoint rewind, and session rename. Earlier rounds already covered built-in tools, subagents, MCP transports, permissions, resumable/forked sessions, settings, skills/commands/agents, compaction, and command hooks.

### Checks run

- `cargo test`: **56/56 passed** (`/tmp/meccha-test2.log`). New tests cover schema validation and combinators, HTTP hook POST/decision/systemMessage handling, plugin `hooks/hooks.json` + `.mcp.json` loading with plugin-root expansion, multi-checkpoint rewind, and `ToolSearch` schema loading.
- `cargo build --release` succeeded; installed to `/home/wsl/.cargo/bin/meccha` with the safe replace flow.
- **Structured output, live model:** `mech -p --output-format json --json-schema schema.json ... 'Reply with only the JSON object {"status":"ok","n":2}...'` returned `subtype=success`, `is_error=false`, `structured_output={"n":2,"status":"ok"}`, `num_turns=1` (exit 0).
- **Schema retry bound, deterministic local mock:** mock Anthropic server always returned plain text `this is not json`. With `--json-schema schema.json`, Meccha made exactly **3** requests (initial + 2 retries), then returned `subtype=error_invalid_output`, `turns=3`, `structured_output=null`, exit 1. An earlier attempt against Arcane with an intentionally unsatisfiable schema hit a transient provider stream error before validation; the deterministic mock verifies the retry/error path.
- **Token budget:** `--max-total-tokens 1` returned `subtype=error_max_budget`, `is_error=true`, exit 1, with the saved-state/continue message. `--max-budget-usd 0.5` without configured pricing refused with a clear error and exit 1 rather than inventing prices.
- **Fallback model, local mock:** mock server returned HTTP 404 for model `primary` and a valid SSE reply for model `fallback`. `--model primary --fallback-model fallback` returned `subtype=success`, `result='fallback-ok'`, `modelUsage` keyed by `fallback` (exit 0). A live Arcane check with an arbitrary unknown model did not exercise fallback because that server accepts any model id.
- **ToolSearch + deferred MCP, live model:** a stdio MCP server exposed 13 tools (`mcp list --json`: `status=connected`, `tools=13`). With `--mcp-config` pointing at it, `mech -p ...` answered `Use ToolSearch to load mcp__many__tool13, then call it...` with `subtype=success`, `turns=3`, `result='MCP_TOOL_13_RESULT'`. This verifies the >12-MCP-tool deferral, ToolSearch schema load, and subsequent MCP call end to end.
- **Interactive REPL, tmux:** in a fresh directory, `/rename sdk-parity-round` printed `Renamed session to: sdk-parity-round`, and `/checkpoints` printed `No file checkpoints in this session.` Screenshot: `docs/screenshots/sdk-parity-commands.png`.
- **Unit-tested only:** HTTP hook execution (local TCP listener with decision/systemMessage), plugin hook and MCP loading, GitHub-style schema keywords, multi-step rewind semantics, and ToolSearch against the built-in catalog.

### Known gaps after this round

- `prompt`, `agent`, `mcp_tool`, and async hooks are not executed; unsupported hook types produce warnings. Extra SDK events such as `PermissionRequest`, `PermissionDenied`, `FileChanged`, `ConfigChange`, `PreModelSwitch`, and `PostModelSwitch` are not emitted.
- Checkpoints persist backups on disk but the in-memory checkpoint list does not survive a process restart, and rewind covers files, not conversation history.
- Plugin loading uses explicit `--plugin-dir` roots only; marketplaces, automatic namespace prefixes, and mid-session hot reload are not implemented.
- `ToolSearch` deferral activates only when more than 12 MCP tools are connected; built-in schemas always load upfront.
- Provider pricing is opt-in via `provider.pricing`; a configured-price `--max-budget-usd` live run was not exercised (only the missing-pricing refusal and token budget were).
- Effort/reasoning-level settings and programmatic custom tool callbacks (in-process SDK functions) are not exposed.

## Agent capability round (latest)

This round focused on agent-side capability, not new human commands. The main agent now gets more from its subagents without a more complex CLI.

### Added

- **Subagent structured output:** `Agent` accepts `output_schema` (object or path). The child validates and retries its final answer through the existing schema engine, so callers receive machine-readable JSON.
- **Subagent resume:** subagent conversations and metadata are saved under `<session>.files/subagents/<agent_id>/` (`messages.json`, `meta.json`). Agent results include `[agent_id: …]`; a later `Agent` call with `resume` continues that subagent with its saved context. A prompt may be omitted on resume.
- **Skill preloading:** agent definitions support `skills:` frontmatter (and `--agents` JSON `skills`), and `Agent` accepts a per-call `skills` array/string. Full skill instructions and base directories go into the child prompt; unknown names produce a clear note.
- **Per-agent persistent memory:** each agent type maps to `.meccha/agent-memory/<slug>.md`, loaded into its prompt. Writable agents are told they may update it; `memory: false` opts out.
- **Shared long-horizon state:** subagents receive the parent session's persisted mission/task ledger through the normal harness prompt injection (no duplicate block).
- **Turn control:** agent definitions support `max-turns` / `maxTurns`; `Agent` accepts `max_turns`, capped by the session turn budget.
- **Parallel read-only tools:** batches made only of safe read tools (`Read`, `Glob`, `Grep`, `WebFetch`, `WebSearch`, `ToolSearch`, MCP resource reads, task reads, `BashOutput`) run concurrently. Batches with `Agent` keep their existing parallel behavior. MCP tools with unknown side effects are not auto-parallelized.
- **New built-in `security-auditor`:** read-only security/vulnerability research agent (Read, Glob, Grep, Bash, WebFetch, WebSearch, ToolSearch) for authorized targets, with evidence/severity/remediation rules. Built-in agents are now 9.

### Checks run

- `cargo test`: **58/58 passed** (`/tmp/agent-test2.log`). New tests cover custom agent parsing of `max-turns`, `skills`, `memory`, presence/constraints of built-in `security-auditor`, parallel read-only classification, and agent slug sanitization.
- `cargo build --release` succeeded and was installed to `/home/wsl/.cargo/bin/meccha`.
- **Skill preload + per-agent memory + custom agent, live:** a custom `demo-agent` with `skills: demo`, `max-turns: 12`, and `.meccha/agent-memory/demo-agent.md` was delegated a task by the main agent. Result: `SKILL_PRELOAD_MARKER_42\nAGENT_MEMORY_MARKER_99` (exit 0, 2 turns).
- **Resume, live:** the saved `agent_id` from that run was resumed with `Agent resume=<id>`. The subagent recalled both markers from prior context and appended `RESUMED_OK`; saved `messages.json` grew from 2 to 4 messages.
- **Structured subagent output, live:** an `Agent` call with an `output_schema` returned `{"skill": "SKILL_PRELOAD_MARKER_42", "resumed": true}` plus the agent id footer.
- **Shared ledger, live:** after `TaskCreate` created `SHARED_TASK_MARKER_888`, a subagent asked to report the shared task subject returned it from the injected ledger. The first run showed the ledger duplicated because both the custom subagent prompt and the normal harness prompt injected it; the duplicate injection was removed, rebuilt, and a follow-up run confirmed the block appears **once** and still reports `SHARED_TASK_MARKER_888`.
- `git diff --check` clean; no forbidden product names added.

### Not verified live / limits

- `security-auditor` was verified as a loaded built-in definition and tool restrictions in unit tests, not with a full live vulnerability audit.
- Per-agent memory **writes** by a subagent were not exercised live; only memory loading was.
- Parallel read-only concurrency was verified by unit classification of the tool set, not by timing a live batch.
- `max_turns` parsing/override path was unit-tested, not measured against a live subagent that intentionally hits the cap.
- Subagents remain synchronous from the caller's view: no background subagent that survives the tool result, and no worktree isolation.
- Subagent transcript is saved at the end of its turn; a crash before then can lose that turn's subagent transcript.

## Rigorous agent verification and general-autonomy round

This round closed every item that was previously marked "not verified live" and extended Meccha beyond coding-only work without adding human CLI commands.

### Live verification of previously unverified agent limits

- **security-auditor full audit (live):** an authorized local Python test service with six planted flaws was audited by the `security-auditor` subagent through the main agent. The main run used 6 turns and independently re-ran key proofs. It reported 8 verified findings with file/line, evidence, impact, and fixes: OS command injection (Critical, `/ping` ran `id`), SQL injection (High, `id=1 OR 1=1` dumped all users), path traversal (High, `/download?file=../secret.txt` read the flag and `/etc/passwd`), hardcoded admin token (Medium, `/admin` returned 200 with `dev-admin-123`), reflected XSS (Medium, raw `<script>` in `/search`), plaintext credentials returned by the API (Medium), verbose error disclosure (Low), and missing security headers / stack fingerprint (Info). Areas checked with no findings were also reported.
- **Subagent memory write (live):** a writable custom `memory-writer` agent appended `MEMORY_WRITE_MARKER_314: live write verified.` to `.meccha/agent-memory/memory-writer.md`, then read it back. The file on disk contained exactly that line.
- **Parallel read-only tools (live timing):** deterministic local mock LLM returned two `WebFetch` calls in one batch against a local HTTP server that sleeps 1.2 s per request. Timestamps: both requests started within 0.0005 s, they overlapped, both completed in 1.202 s total (sequential would be 2.4 s), and both `SLOW_PAGE` results reached the next model request. `llm_requests=2`.
- **Subagent max turns (live, deterministic mock):** custom `cap-agent` with `max-turns: 2` was told to call Bash forever. Mock request log showed order `parent -> child -> child -> parent`; the child made exactly 2 model requests and stopped. The Agent result contained `Subagent 'cap-agent' ended with error_max_turns: Reached the maximum of 2 model turns...`. Its transcript was saved under `.files/subagents/<id>/messages.json`.
- **Synchronous subagents and absent background/worktree controls (live + unit):** the same request log showed the parent's next request only after both child requests completed. A schema test asserts `Agent` exposes `resume`, `output_schema`, `skills`, `max_turns`, `subagent_type`, and `prompt`, and does not expose `background`, `run_in_background`, `worktree`, or `isolation`.
- **Mission state / ledger duplicate fix (live):** after the earlier deduplication fix, a subagent reported the shared task ledger block appears exactly once and still returned `SHARED_TASK_MARKER_888`.

### General autonomy, intent, research, collaboration, and memory

The built-in agent prompt now states domain-agnostic behavior instead of coding-only behavior. It adds:

- **Intent verification:** restate the user's goal and the smallest useful change first; translate vague or sloppy prompts into a concrete goal, constraints, and acceptance criteria; infer reversible details and prototype instead of asking; ask only for irreversible or genuinely unknowable decisions; record open-ended intent with `GoalUpdate` and verify the result against that intent.
- **Autonomy and full computer use:** treat the machine as the agent's own workspace; use Bash to inspect, install, run, test, and automate; use desktop/media tools available on the machine (`xdotool`, `wmctrl`, screenshots, OCR, Playwright, Blender, ffmpeg, Python); check installed tools and install missing ones instead of assuming. Keep working without asking whether to continue; pause only for irreversible or shared destructive actions.
- **Autonomous research:** use WebSearch and WebFetch proactively without being told; search docs, RFCs, papers, source repositories, issues, advisories, and writeups; read primary sources, cross-check claims, cite URLs, separate evidence from inference, and delegate broad reading to the `researcher` subagent. The researcher prompt now explicitly searches several angles and follows citations.
- **Collaboration and swarms:** thread goal, scope, constraints, and required evidence through every subagent brief; run independent Agent calls in parallel; keep shared findings in the mission/task ledger and memory; challenge weak claims and verify work that affects the result; resume only when saved subagent state is worth keeping; keep concise notes on disk for multi-session work.
- **Tiered durable memory:** always-loaded memory stays small (`MECCHA.md`, `AGENTS.md`, rules, lessons). Longer-lived knowledge goes in `.meccha/memory/<topic>.md`, with `.meccha/memory/INDEX.md` as a small topic/summary/tag map that loads automatically. Topic files are recalled on demand with Read/Grep. Short-term continuity stays in the conversation, compaction, and the persisted mission/task ledger; per-agent memory remains in `.meccha/agent-memory/`.

### Bible-scale live gauntlets

- **Open-ended research from a sloppy prompt (live):** prompt: "ok so i keep hearing quic is the future but our datacenter team says it is slow under load or whatever. figure out whether that is real, what actually causes it, and what the current evidence says. write a short decision brief with citations in brief.md. do not ask me stuff, just figure it out." No tools or research method were named.
  - The agent created a mission with 5 verifiable criteria and next steps, downloaded and read two primary papers, ran 3 subagents in parallel, built a todo list, recovered after the provider dropped long subagent streams by resuming the saved session and mission, and wrote `/tmp/research-gate/brief.md` (21.5 KB, 16 citation URLs).
  - The saved mission ended `status=done`, `5/5 criteria done`, with 10 recorded facts and artifacts.
  - Independent checks: 16 URLs resolved (ACM DOI links returned 403 to curl due to bot blocking; the agent verified those DOI titles through Crossref during the run); spot-check `curl` returned 200 for arXiv 2309.10516, arXiv 2309.16395, RFC 9000, arXiv 2505.09222, and arXiv 2505.21769.
  - Limits observed: very large parallel subagent streams can end in `provider stream error: error decoding response body` when the provider drops a connection after output has started. Meccha did not retry after deltas were emitted; resuming the saved mission continued cleanly. The final post-completion mission audit ran past the test timeout, so the final audit verdict was not observed, although mission state and the brief were complete before that.
- **Unit tests:** `cargo test` reports **60/60 passed**, including new tests for memory-index loading, intent/research prompt rules, and Agent schema capability fields.
- **Creative open-ended gauntlet (live, non-security):** in an empty project the vague prompt "i want a tiny terminal game for my kid about a lighthouse and storms that is actually fun and not half baked. make it work, test it, and leave notes so we can keep building it. do not ask me questions, just make good choices." produced a working single-file Python game (`lighthouse.py`, ~35 KB) and a ~25 KB test suite covering simulation, storm/wind logic, screen rendering, input parsing, deterministic runs, and PTY end-to-end play. Independent run: **40/40 tests passed**.
  - The main run hit repeated provider stream drops after long outputs and one model output that printed an XML-style `<tool_call>` block as text. The saved session, todo list, and files let each resume continue; the model then called Write/Edit correctly and produced the game.
  - A fresh session in the same directory read the project without the old transcript, ran the tests, audited the code, and applied four real fixes (gust direction, sail/HUD overlap, narrow-terminal HUD, and a review-triggering loop) with regression tests. That session timed out before writing docs, so a follow-up session wrote `README.md` and `NOTES.md` (controls, run/test instructions, architecture, known gaps) in 8 turns and verified the 40-test suite. The auto-review subagent hit a provider error in that last run, so the docs were verified directly instead.
- **Memory recall (live):** a workspace with `.meccha/memory/INDEX.md` plus a `deploy-token.md` topic file was asked "what do we know about the staging token rotation and canary port?". The agent read only the relevant topic file and returned the stored rotation schedule, manual command, and canary port in 3 turns.

## Interactive control, steering, and UX polish round

Focused fixes for keyboard control and live steering in interactive mode, verified against deterministic local mock providers through a real PTY.

### Fixed behavior

- **Ctrl+C after a long stream hung the turn:** dropping the turn future left the agent's event sender alive, so the renderer waited forever. `abort_interrupted_turn` now releases the sender, clears edited tracking, and closes any dangling tool calls with explicit error results, so the next prompt starts from valid history. PTY check: Ctrl+C during a streaming response returned to the prompt immediately and a second prompt completed normally.
- **Esc did nothing in the main prompt:** `Esc` is bound to line interrupt with a 25 ms key-sequence timeout. PTY check: typing text then `Esc` clears the line and returns to the prompt.
- **Esc and Ctrl+C in dialogs:** permission approvals, `AskUserQuestion`, and `/subagents` selection now read raw keys with Esc to cancel and Ctrl+C to interrupt. PTY checks: `Esc` at a Write approval denied it and the file was not created; answering `1` allowed it and created the file; `Esc` at a question cancelled it and the turn continued; answering `2` selected the second option.
- **Ctrl+C in `!<command>`:** the shell run is now interruptible and `kill_on_drop` stops the child. PTY check: `!sleep 10` followed by Ctrl+C returned to the prompt with `Command interrupted`.
- **Raw terminal input:** a small poll-based reader thread keeps stdin raw only during turns, restores the original termios state on drop, ignores arrow-key escape sequences, and routes dialog keys separately from steer text.

### Live steering

- Typing during a turn updates a bottom composer line (`✻ › your message`) with `Enter sends · Esc interrupts`; submitted messages show as queued until the agent drains them.
- The agent injects queued steering messages at the next model step as a `<steer>` user message, persists them to the session, and emits a styled `↳ steering:` notice. Steering also prevents a final response from ending the turn when a steer arrived while it streamed.
- PTY check with a 4 s mock stream: typed `please focus on tests`, submitted with Enter, second model request contained the steer (`<steer>` in messages), mock returned `STEERED_OK`, total model requests: 2.

### Visual and wording polish

- Bottom status line now shows `type to steer · Esc interrupts`, queued steer count, and switches to a live composer with the spinner glyph while typing.
- Steering notices use a distinct lavender `↳ steering:` style instead of generic dim notices.
- Permission and question dialogs show `Esc cancels` in their prompts and print a dim `Permission cancelled (Esc).` / `Question cancelled (Esc).` note.
- Banner and `/help` hints list `Esc cancels input · Ctrl+C interrupts turns · type while working to steer · Ctrl+D exits`.
- Renderer clears the composer before the final result line, and never hangs waiting for a detached sender (600 ms timeout with abort fallback).

### Limits

- A steering message interrupts an in-flight model stream or running tool batch immediately; foreground shell children stop via `kill_on_drop` and dangling tool calls are closed with error results. Between steps it is applied at the next model request.
- Slash commands that wait on the network (for example `/model` without an id or `/doctor`) still use the normal terminal mode; Ctrl+C exits rather than cancelling only that request.

### Immediate steering and loop guards

- **Steer during a 20 s tool:** a deterministic mock issued `Bash(sleep 20)`; typing `hey` + Enter stopped the tool and restarted the turn in **0.32 s**. The second request contained both the closed tool result (`Interrupted by user steering`) and `<steer>hey</steer>`, and returned `STEERED_TOOL_OK`.
- **Steer during an 8 s stream:** typing `hey` + Enter cancelled the streaming response and restarted in **0.32 s**; the second request contained `<steer>hey</steer>` and returned `STEERED_STREAM_OK`. Partial text was closed by the steering notice before the new response.
- **Repeated tool-call guard:** a mock that always returns the same `Bash(echo hi)` call stopped after 3 consecutive identical requests with `subtype=error_repeated_tool_calls` and a clear result message instead of looping to `max-turns` (3 requests total, exit 1).
- **Empty response guard:** a mock that always returns empty text retried once, then returned `subtype=error_empty_response` (2 requests total, exit 1).
- **Looping (root causes, 2026-12-21):** the line-loop stream guard and all repeat nudges were removed in favour of fixing the causes found in a real looping session: the server decoded greedily when no sampling was sent (three identical replies to the same prompt; varied with temperature 0.7), every past thinking block was replayed to a non-Anthropic server (up to 40k characters of looping reasoning per turn in context), and commands killed by a signal (a `pkill -f` matching its own shell) returned a bare `(no output)` error. Unit tests cover the sampling rule, thinking replay scoped to the current tool loop, and the self-kill explanation.
- **Dangling tool repair:** each new turn closes a trailing assistant tool call with synthetic error results before appending the user prompt, so a session saved by a killed process still sends a valid request.
- **Visual composer overhaul:** the idle composer is now a bordered box with `╭─ mode · model · N% ctx` header, `│ ❯` prompt, and `╰─` footer; the bottom status line remains the live steering composer during turns.
- **Unit tests:** `cargo test` reports **60/60 passed** after these fixes.

## Release v0.3.0 verification

Date: 2026-12-21. Full interactive UX overhaul (see `docs/DESIGN.md`): shared design system, one `● Verb(target)` / `⎿ result` transcript grammar, arrow-key permission and question dialogs that erase themselves, rejecting a tool stops the turn, subagent approvals through the parent dialog, live subagent rows and a full-screen `/subagents` session browser, a `Ctrl+O` transcript viewer with search that survives `/compact`, a resize-safe composer with paste chips, `!` output shared with the model, `/commands` and `Ctrl+O` queued during a turn, first-run guidance, a shared doctor, resume replay, and pickers for `/model`, `/theme`, `/permissions`, `/resume` and `/rewind`.

Build: `cargo test` 190 passed, 0 failed; `cargo build --release` produced `meccha 0.3.0 (linux/x86_64)` with no warnings. Play-tested end to end in tmux against the live `crucible` model at 40, 50, 60, 80 and 110 columns, with and without `NO_COLOR`, by four critical play-testers and five fix agents. Screenshots were rendered for each fix.
