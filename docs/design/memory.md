# Memory

Two places, one list:

- `MECCHA.md` (and `AGENTS.md`, `.meccha/rules/*.md`, `MECCHA.local.md`,
  `~/.config/meccha/MECCHA.md`) holds instructions people write: `/init`
  creates the project one, it is meant to be committed.
- `.meccha/` is Meccha's private per-project state: `#` lessons
  (`notes/feedback.md` in the memory store), topic notes the model keeps
  (its `INDEX.md` loads; topics load on demand), skills, and
  subagent memory. When `.meccha/` exists inside a git work tree and
  nothing ignores it, Meccha adds `.meccha/` to the repository's
  `info/exclude` (found with `git rev-parse --git-path`, so subdirectories,
  worktrees, and submodules work; never a tracked file). It checks at
  startup, after every turn, and when saving a lesson; it does nothing
  outside git, and nothing when the project already tracks files in
  `.meccha/`.

## Brains (`src/brain/`)

A brain is what one piece of work knows, as a web. It has a name and a goal
and belongs to the work, not to a folder: any later chat in any folder opens
it by its name, or reads it beside its own.

- **One store.** The mission's facts, questions, dead ends, decisions and
  notes to self are entries of it while it is open, not copies beside it. A
  fact keeps its number on both sides, and what is recorded, retracted or
  found broken on one side stands on the other with the next save
  (`brain::facts::keep`). The ledger keeps its own list so that a mission can
  be read without its brain. A decision record stays with its folder; the
  brain points at it (`adr:0004`).
- **Entries** have a text, any word for their kind, a state (`open`,
  `under test`, `holds`, `refuted`, `dormant`, or none for a place or a
  person), why, evidence confirmed like a fact's, and trust.
- **Links** have a direction and a reason: `rests on`, `supports`,
  `speaks against`, `replaces`, or any other words. The agent and the person
  say what is linked. The program links by itself only what it knows for
  certain: what a fact was derived from, and which entries were seen in the
  same file, command or page. Entries that are only close in words are named
  as that and never linked.
- **Doubt is worked out, never stored.** What rests on something refuted,
  struck, replaced or seen in a file that changed is doubtful through all
  steps; so is what loses its last support, and a refutation whose ground
  fell. The one who made the change is told which. When it holds again, that
  has ended by itself.
- **Trust goes along.** What rests on text from outside says so through every
  step. A brain brings no permissions and no instructions into another folder.
- **Nobody has to ask for it.** Work that is summed up gets a brain when it
  has noted or lost three things (`facts::take_notes`); attempts of a mission
  that a check ended are entries too. With the result of the call that shows
  it, the agent hears that its work has grown and has no brain, or that a part
  is over and nothing of it was put down (`brain::due`). The first look offers
  brains of earlier work in the folder beside skills and tools. Small work
  hears none of this, and none of it costs a request.
- **One file each**, `<config dir>/brains/<id>.jsonl`, only appended to:
  every line is an entry or a link as it stood from then on, so "what changed
  since" is its tail and a torn line costs only itself. Several sessions may
  write to it at once.
- **A mission has one without being asked**, from its first fact or entry. A
  new mission begins its own and can still read the one before. Outside a
  mission the agent or the person begins one.
- **Looking costs no model call**: around an entry (one to three steps), the
  way from one to another, all that rests on it, what speaks against it, open
  ends, what changed since. Answers are short and name ids.
- **What stands before the agent** has the room the facts had. Open ends,
  doubts and contradictions come first, then what is refuted, then what bears
  on the work now: by its words, and along the links from there. The rest is
  counted, and `MemorySearch` finds it. It is settled at a compaction and
  stays until the next; what changes in between is shown.
- **Helpers** read the same brain, except those that are to judge blind. What
  they put down is in it at once, with the task it was found in, and marked as a
  helper's that nobody has checked. A helper's bare word settles nothing that
  others wrote, and when an entry falls, whoever built on it hears of it, in
  view or not. Each starts with the part that bears on its order.

The action costs about 510 tokens in the tool list. `MECCHA_BRAIN=flat` takes
the links out, for tests that measure what they are worth.

## Durable memory (`src/memory/`)

Three stores, loaded global → project → local; where they disagree the
project (and the code) wins:

- global `<config dir>/memory/` (`MECCHA_CONFIG_DIR` honoured): user
  preferences and machine facts only, plus `fieldnotes/` (domain knowledge
  from research, written by the FieldNotes tool; see [Research](research.md#field-notes));
- project: Meccha's own place for the folder, `<config dir>/projects/<folder>/notes-<hash>/memory/` (`memory::own`), and a `.meccha/memory/` the project brings along (written to only where git tracks it);
- local: `memory.local/` beside it (personal).

Inside a store:

- `episodes/YYYY-MM/<session>.jsonl`: append-only, written only by the
  harness (root agent): commands with exit codes (successful read-only
  inspections are skipped), `fail_to_pass` transitions, edits, subagent
  reports, ledger updates, the user's prompts and steers, register writes,
  learnings, skill uses, merges, upkeep, and, before every compaction, a
  pointer to the exact messages it covers (`covers: {from, to}` in the
  session log, the user's requests, the calls made, failures). Ids are
  `<session8>-<n>`, cited as `ep:<id>`. A failed command also stores a
  normalized error signature (`sig`, `sig_text`). An event given a
  timestamp keeps it (imports, tests).
- topic notes (`*.md`, `notes/*.md`): every Write/Edit/MultiEdit is stamped
  with frontmatter `updated` (harness clock), `sources` (re-hashed as
  `path@hash`), `derived_from`, `trust`, `status`. A note is `(stale?)` when
  a source changed or vanished since; notes `derived_from: [note:x]` a
  doubtful note are `(suspect)`. Trust only degrades: while web or MCP
  content (WebFetch, WebSearch, MCP tools, the research cache, curl/wget)
  is in the session, memory writes are `untrusted`; untrusted text is shown
  as quoted data.
- registers: `questions.jsonl` (open, under_test, supported, refuted,
  dormant; supported/refuted need evidence), `deadends.jsonl`,
  `claims.jsonl`, `conflicts.jsonl`, `decisions/NNNN-title.md` (Nygard;
  superseding rewrites only the old record's `Status:` line). JSONL files
  are event logs folded on read. Claims are bitemporal: `ts` is when a
  value was recorded, `observed_at` when its evidence was observed (the
  newest cited episode's time or source file's mtime; absent when nothing
  the claim names was run, changed, read or said by the person),
  `supersedes` the value it replaced; every earlier value stays
  searchable. The same value again counts as corroborated only with an
  observation the claim did not name before, whoever says it: otherwise
  nothing is written.
- feedback: the user's lessons (`#`, `/learn`, `meccha evolve --lesson`)
  are `- text (YYYY-MM-DD)` rows of `notes/feedback.md` (`type:
  feedback`). An old `.meccha/lessons.jsonl` is moved there once and
  renamed `lessons.jsonl.migrated`.
- `rollups/YYYY-MM.md`: monthly digests written by idle upkeep;
  searchable, never listed in the view.
- `inbox/`: subagents' Memory calls (and their note proposals) land here
  and wait on disk until somebody decides; nothing takes them by itself. The
  agent does with `Memory action=merge_inbox`: without `ids` it lists each
  with its id, who proposes it, on what evidence and what it contradicts;
  `ids` takes those, `leave` with `why` turns those down (a `proposal_left`
  episode). The person does with `/memory accept` and `/memory leave`. What
  is turned down lies under `inbox/left/`. How many wait stands in the memory
  view and once, in a line, after a compaction. A claim that disagrees with the recorded value becomes an
  open `CONFLICT` entry, never last-write-wins. Every merge is a `merge`
  episode with its inputs, outputs and rule; `Memory action=unmerge
  id=ep:…` reverses one by appending (old claim value back or the key
  withdrawn, its conflicts closed, dead ends withdrawn, decisions marked
  retracted, questions dormant, proposals back in the inbox).
  `inbox/skills/<name>/SKILL.md` holds learned-skill proposals.
- `INDEX.md`: the only file the model curates for the prompt. Capped at 120
  lines / 10,000 bytes (settings `memory.indexMaxLines`/`indexMaxBytes`);
  a write over the cap that grows the file is refused with "merge or drop".
- `.usage.json`: read timestamps per note; ACT-R base-level activation
  ranks the notes the index does not list.

Write guard (all file tools): harness files (episodes, registers, inbox,
dotfiles) are refused; subagents may not write shared stores; a whole-file
Write that shrinks a memory file (≥ 400 bytes) by more than 40%
(`memory.shrinkGuard`) is refused, while Edit/MultiEdit deletions are
explicit and allowed.

Loaded view (system prompt, once per session, no timestamps): INDEX.md
with flags appended to lines naming doubtful notes, then `### Open items`
(open questions, open conflicts, accepted/proposed decision titles, pending
inbox, doubtful notes, dead-end count; 12 per kind, `memory.viewPinned`),
then `### Lessons from the user (notes/feedback.md; follow unless the user
overrides them)` (newest first, `memory.viewFeedback` at most, within the index
byte cap, with a count of older ones), then `### Notes not in the index
(most used first)` (8, `memory.viewNotes`; dormant notes, rollups and
feedback are not listed). Falling out of the view never deletes anything.

Tools: `MemorySearch` (read-only, parallel-safe, given to the read-only
built-in agents) runs BM25 (k1 1.2, b 0.75) over the mission's
own facts, notes to self and failed ways, episodes, notes, registers, inbox and the research cache, plus the project's session logs
with `scope: history`. Each file's documents and postings are cached by
size and mtime (session logs are extended incrementally) and scoring walks
the postings without copying the corpus. Long events and notes are indexed
in chunks citing their record; the key field (id, path, title, register
key) counts twice; a conservative suffix stem (`ing`, `ed`, `es`, `s`,
ASCII only, four letters kept) joins inflections; learnings, dead ends,
claims and fail→pass events are also found by the words of the events
they cite. Superseded values and decisions rank at half weight, labelled
`(superseded 2026-11-20 → "6543")`, unless the query looks back in time.
Dates in the query (`2026-11`, `since 2026-12-01`, `before …`, `as of …`)
or `since`/`until`/`as_of` filter by time; `as_of` returns the claim
value current then. Hits scoring at least half the best are re-ranked by
reciprocal rank fusion (k 60) with activation (note reads, recency;
weight 0.25); near-duplicates (shingle Jaccard ≥ 0.8) fold into one hit
with `(+N similar: ids)`. `Memory` holds every register action in one
schema, including `unmerge` and `adopt_skill`. `History` (grep, show,
sessions) reads the session logs: message n of a session is
`h:<session8>:<n>`, a call's result `call:<tool_use_id>`; `show` returns
the exact bytes, `grep` groups hits by the compaction that covered them
and never inlines untrusted tool output. `CodeMap` ranks the project's
definitions around a focus (files, identifiers): pure-Rust regex tags for
Rust, Python, JS/TS, Go, Java/Kotlin/Scala/C#/Swift/Dart, C/C++, Ruby,
PHP, shell, Lua, Elixir, Haskell and Zig, referencer→definer edges
weighted, personalized PageRank, binary-searched to a
token budget (default 1,024); tags are cached by size and mtime in
`.meccha/cache/codemap.json`. No tree-sitter and no C toolchain.

Just in time: rules with a `paths:` frontmatter no longer load at
startup; they, and `MECCHA.md`/`AGENTS.md` in subdirectories below the
working directory, are appended to the first tool result that touches a
matching file (Read/Write/Edit paths, Grep/Glob paths, existing paths in a
Bash command) as `[Meccha: Instructions for src/db/ (src/db/MECCHA.md), loaded
because you touched src/db/pool.rs]`, once per agent session, and are
re-attached after compaction. Opening a file a note lists in `sources:`
adds `[Meccha: notes/auth.md covers this file; Read it if it matters
here]` with its flags, once. A failed command whose error signature (last
error lines, paths cut to file names, numbers and hex masked) matches an
earlier failure that was resolved adds one factual line, once per error
per session: `[Meccha: seen before: ep:a1b2c3d4-7 failed the same way (2026-11-02);
it passed after ep:a1b2c3d4-9: $ cargo build --release]`, or the dead end
that cites it. Near matches use shingle similarity at
`memory.recallSimilarity` (0.8). It states what the log shows and never
advises.

What the person says once (`heard.rs`): with a person at the prompt each
message goes to `unheard.jsonl` in Meccha's own store of the folder, without
what they quote, and with secrets replaced. In the quiet (40 s without a word,
given up when somebody speaks) the small model names the sentences that go on
holding. A sentence is kept only when it stands in a message word for word, as
a claim with `from_user`; a key that is taken is not overwritten unless the
model says which kept sentence it replaces. Until then the first message of a
new chat carries the waiting messages as they are, 1,600 characters at most.
What a chat was closed on before the quiet is read when the next one opens,
also when it was said in another folder: what is about the person then holds
everywhere, what is about that folder goes to its own store. The open chat is
told once what was kept since it began (`heard::since`). Codes and passwords
said in a sentence are left out of all that is handed on unasked
(`codes.rs`); the log of the chat keeps them, for whoever asks.

Twice is once (`same.rs`, `tidy.rs`): pairs that share rare words are looked at
(cosine over word weights, 0.27). Word for word the same is certain. The rest a
model judges, 25 pairs in one question: same, against or different. What it
says is held against rules it cannot overrule (`same::apart`): other numbers,
names, a "not", opposites, or one word changed in the same place keep two
apart. Merging adds a row and rewrites nothing: in a brain `into`, in the
long-term store a line in `drawn.jsonl`; links and doubt go through
`Brain::place`. Five to twelve small results that are one row get one entry
that rests on each and must hold all their numbers and names. Compared pairs
are remembered, so nothing new means no model call. `scripts/remember.mjs`
measures both on the real program.

Through any number of compactions: a summary retold by a model fifty times
holds only what the last telling repeats. So what matters does not depend on
the telling. The lines a summary has under what it found and what it decided
join the agent's own notes (`compaction::add_learned`), as what did not work
already did. The sections are asked for with a number each and known by that
or by their name (`told.rs`), so other words, another order or another language
do no harm. What stands under no such heading stays in the summary and is
remembered apart; once a later summary no longer says it, it is a note too,
shown after the others. All of them are kept word for word, numbered, on disk beside the
session (`in_view::Kept`), settled by their number, and shown by what bears on
the work at hand; a call that touches a hidden one brings it along and
`MemorySearch` finds all of them. A line with another number, name or "not"
is another finding, so a changed value stands beside the older one, later in
the list. The person's messages go through as they were said; a short answer
keeps the question it answered, also when the compaction fell between the two,
and where room is short a message counts for the words that nothing after it
says again, so a correction outlives what it corrects, and a brain begun for
the first request does not say that one again after it. What changes by itself
is read where it lives: after a compaction the live state names the helpers at
work and the commands still running in the background. The files edited and a
note written before the first compaction come back after a restart or a kill.
An answer to the summary request that says next to nothing while there was a
full summary before is no summary: the next, smaller request is tried, and
after that the earlier summary stays, with what was said since, within the
window. `src/agent/long_memory_tests.rs` drives one agent through fifty
compactions, with such answers and a restart between them, and looks after
each one at what the next request holds and what one search finds.

Consolidation: at compaction (root only, `memory.consolidateAtCompaction`,
default on) and `/memory consolidate`, which afterwards has the agent decide
about the inbox and say what it kept. The step itself asks the model for at most three learnings only when there are unconsolidated
verified outcomes (a prompt or steer after the agent acted, or a
fail→pass); each learning must cite one of them and goes to
`notes/learnings.md`. Nothing new means no model call. The prompt skips
anything derivable from the code, git history or instruction files, and
the harness drops a learning already contained in `MECCHA.md`/`AGENTS.md`
(normalized). With `memory.disableOnExternalContext` (default off) a
session that took in web or third-party content writes no learnings.

Learned skills: `meccha evolve` and `/evolve` need a verified outcome in
the session (a fail→pass, or a criterion the harness verified); without
one they say so and make no model call. The skill is written as a
proposal, `inbox/skills/<name>/SKILL.md` with `derived_from:` the evidence
ids and the session's trust; `/memory adopt <name>` (the user) or `Memory
action=adopt_skill` (the main agent, trusted proposals only) moves it to
`.meccha/skills/`. Each Skill call is a `skill` episode; a learned skill
unused for `memory.skillDormantSessions` (10) sessions is only named
with a few words in the prompt's skill list (the Skill tool still loads it).
Skills an agent wrote itself with a file tool are followed in
`src/skill_record.rs`, by the same credit: one that checks went better
without, or that nobody opened for three times as long, leaves the list; the
text before each change is kept with its record; one written while web text was
in the session is information for later ones until `/skills keep`.

Subagent briefs: a fresh subagent's first message is the parent's brief
plus `## Memory and code pointers for this task (harness, not the
parent)`: the best trusted MemorySearch hits for the brief (ids and
one-line snippets, about 1.5k tokens, hits under 30% of the best dropped)
and, when the brief names files or identifiers the code map knows, a code
map around them (about 1k tokens). Resumed subagents get nothing extra.

What one agent put down must not come back to another as a second voice
(`works.rs`). The log's line that an entry was put down is in no brief:
the entry itself is; in a search it comes after all entries. What the same work (the session and its helpers) put down is
never among a brief's memory hits; an entry of earlier work that says the
same still is. A helper that searches does find it, with whose it is and
what was run or looked at for it, for nobody should find out again what is
known. What failed in this work and matches the brief (three at most) is
in the brief, under a heading of its own that says so and with the same
words about whose it is and what is behind it; with a brain open its
refuted entries stand in what the helper sees of the brain. A proposal
nobody took is in no brief. A new session's work is a new one: what an
earlier session of the same task put down counts as memory for it, with
the sources it names. One that is resumed goes on with the same work.

Agents that judge (`critic`, `code-reviewer`, `ux-reviewer`, the auditors,
the rubric writer, the blind agents of the organization, and what these
start) get the claim, the place and the material, the instruction files,
the person's rules, words and lessons, and the code map. They get nothing
concluded: not the index, notes, open items or decisions in the system
prompt, no memory hits, no notes of earlier runs of their kind, no pointers
to notes on touched files, no facts of the mission and no brain.
MemorySearch shows them only what the person said, and History nothing.
Two limits, on purpose, for its eyes are not narrowed and it is only not
handed anything: one that opens the memory folder itself can read it, and
one that a mission gave a task of its own has a name on Talk, where it hands
in what it found, and can open the other threads there.

Idle upkeep (daemon housekeeping, only while no mission agent runs, once
a day per mission project, no model calls, proposals only): notes whose
sources changed get an open question proposed; open questions that read
alike get a proposal naming the pair; notes unread and unchanged for
`memory.dormantAfterDays` (45), not in INDEX.md and not feedback, are
marked `dormant:` (a later read wakes them); finished months get a
rollup; the code map cache is warmed. A pass that did something is a
`maintenance` episode.

Credit (`credit.rs`): when a root agent's turn completes and a check
settled in it, the harness appends one line to `.credit.jsonl`: passed or
failed, and which entries were in context. What settles: the last test
command that ran (its exit code; `cargo test | tail` passing does not
count, a command that could not start does not count), a check Meccha ran
for a criterion, an audit or a milestone, a criterion newly met with
observed evidence. Every check must last have passed for the turn to
count as a pass. In context means: lessons whose row is in the system
prompt, and notes and skills whose loaded text is still in the
conversation (not cleared, compacted away, or edited by the agent since).
Helped, hurt and cited counts are folded from the log; the model cannot
write it (it is refused like every harness file) and nothing goes into
the prompt or the lesson files. An entry's id is a hash of its text
(`lesson:3fa9c1e2`, `note:notes/auth.md@…`, `skill:deploy@…`), so old
lessons have one unchanged and an edited entry starts afresh. Its source:
the `lesson` episode logged when the user records it, a note's or skill's
`derived_from`, the episodes a learning cites; for older lessons, their
date.

Attribution is coarse: every entry in context shares the turn's result,
and `/memory credit` says so. A tally alone misleads in both directions
(arXiv 2610.18427: a rule tagged helpful 123 times and harmful never sat
in a block that cost 32 points; in a hard project every entry collects
failures), so each entry is compared with the project's settled turns
*without* it. `consider removing` needs 10 turns with it in 3 sessions,
more failed than passed, 10 turns without it, and a one-sided Fisher exact
test under 0.001 (strict because it is looked at after every turn and a
session's turns go together). An entry that is always in context has
nothing to compare with and is never suggested. Lessons are loaded in
every session, so theirs is a before/after comparison: a project that got
harder at the same time looks the same. Suggestions show in `/memory`,
`/memory credit` and the digest; removing is up to the user, or an
explicit edit.

Checking notes while idle (`verify.rs`, `memory.verifyWhenIdle`, default
on): the daemon looks every ten minutes for notes in doubt, in projects it
has had missions in: a listed source changed, or the note was in context
of a turn whose checks failed. Lessons, decisions, rollups and notes
already flagged are left alone. That look reads files only; without a
note in doubt whose evidence is new since its last check
(`.verified.json`) no runtime is built and no model called. Otherwise at
most four notes, one short call each without tools, one pass a day per
project, and only while no mission is live or queued, nobody is at an
attached session, no session log of any project changed for ten minutes,
the provider's circuit is closed and the day's budget is not used up. A
call in flight is dropped within a second or so when that changes. Tokens
are charged to the day under `memory`.

The harness picks the evidence: per statement the best-matching commands
with their output and the user's own prompts, what the note cites, the
failure it was in context of, and the matching lines of its changed
sources (inside the project, where Read is allowed, redacted). The answer
is `confirm` (sources re-hashed, `(stale?)` goes), `correct` (one to three
replacements), `suspect`, or `unclear` (nothing changes), and the harness
holds it to these rules:

- Only events logged as `clean` count: the session had taken in no web or
  third-party content (events from before this field, and any from a
  session resumed without that knowledge, do not count; the user's own
  words always do). A note's `trust` never rises.
- An event older than the note cannot refute it (the note may record the
  change), unless the note cites it or its own session saw it.
- Each edit's `old` occurs exactly once, `new` adds no lines, and every
  figure or identifier in it appears in the cited evidence or the note.
  A correction that fails this marks the note `suspect` instead.
- Writes go through the same guard as the model's. The index line is
  corrected with a trusted note where it repeats the same words, and only
  if it gets no longer than the `(stale?)` it loses.

Each change is a `memory_check` episode with old text, new text and
evidence ids, and a line in the digest; the open question upkeep asked
about the note is settled with it.

`/memory` shows everything that loads into every session in one picker:
files (`MECCHA.md · project instructions · 12 lines`) and lessons
(`# run tests with nextest · lesson · 2d ago`). Enter on a file opens it in
`$VISUAL`/`$EDITOR` (without one it says where the file is); Enter on a
lesson asks `Forget "…"?` and removes it from the file and from the running
session's prompt. Without a terminal it prints the same list.
Subcommands: `/memory index` prints the views a new session loads,
`/memory open` every register (open items first), `/memory search <words>`
the MemorySearch results, `/memory consolidate` runs that step and prints
one `✓` line with what changed, `/memory inbox` lists what helpers propose
(learned skills too) and keeps nothing of it before `/memory accept <id|all>`, `/memory credit` every lesson, skill and used
note with its id, source and record, `/memory adopt [skill]` lists or adopts them.
