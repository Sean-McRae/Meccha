# Research

WebSearch and WebFetch (`src/tools/web.rs`) do the deterministic work of
research in Rust so every model, however slow, gets the same help
(`src/research/`). Research runs inline by default; each research step names
the plan step it changes or says "no change".

## Look first, then make

The system prompt's `# Look first, then make` section (`context::tests`
holds it to 3,250 bytes and the bare default prompt to 17,500) is the method
every model gets, whatever the work:

- **Seen, not remembered.** The earlier wording sent a model to research when
  a signal or its own doubt called for it. A model that remembers something
  wrongly feels no doubt, so it never looked, and built on the wrong memory.
  Now what decides is whether the thing was opened in this session (or a note
  names where it was seen), never how sure the model feels.
- **An action first.** The earlier wording asked for the field's whole
  pipeline to be walked before starting. Models did that in their head, at
  length. New work now starts by opening the real thing: local for local
  facts, the web for everything else. A small change to something already in
  view needs no more than reading it.
- **Simplest way, whole first version, compare, fix the biggest difference,
  stop when none matters.**
- **The maker is not the judge.** The built-in `critic` agent
  (`context::CRITIC_PROMPT`) gets the request, the result and the examples,
  finds at least one example itself, puts the two side by side and returns at
  most five differences, biggest first, or `No difference that matters`. It
  has no edit tools and no memory.
- The first bullet alone carries the identity, the reason to look and the
  order of work, because small model tiers condense the section to it
  (`models::tier::apply_to_prompt`; the heading is named in `models.json`).

**The first look (`src/first_look.rs`).** Wording alone did not make models
look: measured on the same loose request, a model told to look first still
drew from memory. So the harness does the first look, for every model alike.
Before the first step of a typed request (not a reply, a command or a
subagent) one short side question returns what to look at (none, usually
one, at most four) and whether an ordinary attempt would come out only
passable; no phrase, field or model is keyed on. Only then a second question
asks what sets the best of its kind apart; when that names a long list, a
third shows the model its own list and asks what is missing from it, part by
part, because what comes to mind first is not all it knows. It runs beside
the searches for the first list, nobody waits for it, and what it adds goes
to the work. Meccha runs the searches through
the same permission check and hooks as any call of the model's
(`guarded_call`), only when they are allowed without asking, and adds what
they bring as untrusted data.

- Nobody waits for more than the first sight of the real thing, and for that
  30 s at most. An entry of the answer is searched for as soon as it is
  closed, while the rest is still being written. Telling the real ones from
  the rest, the names of the field and further subjects go on beside the work
  (`Looking`) and arrive as messages between its steps.
- What is told is what a model uses, not all that was found: three thousand
  tokens at the start instead of eleven. The names of the methods come at
  once, each in a line; how one is done waits (`State::how`) until a step of
  the work is at it, that is, until what the model just said or did has the
  words of its name, and then two at most come between two steps. Of a page
  the passages come that answer the question, without its menus; of a search,
  titles and addresses. What was found and not opened is named as such,
  because a first look is a start and not the research.
- Both questions are shown the person's short files (those the request names,
  or all of a folder with up to eight things in it; 6,000 characters in all,
  only what Read may open without asking, nothing named like a secret):
  asked without them, "our oldest customers" became old people, and a list
  of tablets was looked up in general.
- No search the person did not ask for says anything of theirs
  (`src/discreet.rs`). The side question says first whether the request is
  about somebody's own life and lists the names, numbers and addresses that
  are theirs; no search starts before that is known. But a promise of a model
  is not the guard: every query of the look and of the methods goes out
  through one function (`first_look::call`), and there
  names (told by their shape, in any language that writes them with a
  capital), figures, codes, passwords and whole sentences that stand in the
  person's files, or in a request about their own life, are taken out of it;
  what is left without a general meaning does not go. Where the model does
  not say, the strict reading holds. For a personal request
  only the searches it cannot do without go out, not those for how such a
  thing is done well; mostly that is none. A name typed in small letters has no shape
  and rests on the list alone.
- What an earlier look found is offered first (`src/originals.rs`): the finds
  are named in the side question, which picks one by its meaning, and it is
  shown at once and without a search. Matching words found the same thing
  only when it was asked for in the same words.
- What the maker works with and what the person gets are two things, and the
  question keeps them apart: a request for something to write expenses in
  once became a command-line program because its tools were asked for in the
  same breath. The first methods are about who opens the result, on what and
  how. A named program that is not on the machine is said to be missing, with
  the way to have it in the person's own folder, before the first draft.
- Pictures that stay in sight to the end go along with every request, so each
  gets at most 336 KB and an opening message at most 1 MB
  (`tools::picture::{within, fit}`): a coarser JPEG first, then a smaller one,
  and none is left out. The files on disk stay as they are. The picture of
  any other tool gets a coarser JPEG in the same way (`picture::block`), but
  keeps its size in pixels, because positions are read off it.
- A model that feels sure still sees the real thing before it settles: work
  that began without it is held before its second step, for 120 s from the
  start of the look at most. An answer ends the work: what the look finds
  after it is dropped.
- For pictures the model points at the real ones on a numbered sheet, one
  better search is allowed when too few are, more of the same are taken from
  the page that had the best one, and `Compare` measures what they share. A
  whole scene is an original when a scene is what will be made. One picture
  printed on ten things is one picture (`meccha_compare::originals`), shown by
  the copy with the most detail; sizes are judged against each other, never by
  a number, because a sprite is rightly small.
- Held beside the maker's own pictures (`src/look.rs`) are the examples of
  the first subject: what people look at hardest.
- `lookFirst: false` in the config turns it off.

**The moments after it (`src/first_look/moments.rs`, `unbacked.rs`).** The
first look depends on the request, once. Work that goes on for hours gets to
parts nobody thought of then. So five more moments are seen from outside, by
what the messages show and never by how sure the model feels:

- *A part of the work begins.* Each item of the step list has `search`: the
  agent's own words for how this step is done best. Where it left them out, a
  short question goes beside the work, and on a server that does one thing at
  a time the names in the step are searched if nothing opened spoke of them.
  The search begins while the part before is still being made, so mostly
  nobody waits; a part that begins waits 30 s at most. What was found is told
  as the part begins. Of its sentences up to three (those that speak most of
  the part, and say what must or must not be) go into the notes with their
  page, or in a mission into its facts, as quoted text of the web and not as
  proved. Only sentences that say how a thing has to be: one that tells its
  reader to do something is left out, and of a page that gives orders to an
  assistant nothing is kept.
- *A version written from memory* is held against its registry and what
  changed since; when it is of the newest line, nothing is said.
- *An error* is searched beside the work and holds nobody up: its line,
  without paths, addresses and quoted data. A slip of the agent's own hand (a
  name not defined, a file not there) is not, the first time. The second time
  the look goes wider. One whose command went well meanwhile is dropped.
- *Figures, rules, years and names written from memory* are told to the agent
  with its next step: look it up or leave it out. In an answer the person has
  the answer at once and sees what is being checked, and the same reply ends
  with what came of it. When the person writes meanwhile, the check gives
  way to them, as long as nothing of it was said, and goes on afterwards.
  Before something is sent, bought or published the person is asked anyway:
  the question names what was not checked, in the call itself and in what was
  typed there before, and holds nothing up. Where nobody is asked, the agent
  hears it once instead of the call.
- *The end without what was asked for*: steps open, the last command failed,
  or the answer says that it cannot be, and nothing was opened. Facts count
  before words.

A thing made over again without a look, in one turn or when the person comes
back to it, is said too. All go through the first look's own machinery, with
the same guard (`Own::also` adds to it and never loosens it), each thing once.
Where the pages of a search do not hold what was asked, `read_up` goes on by
itself to where things are made, asked, found out and kept (GitHub, Stack
Overflow, arXiv, Wikipedia, the Internet Archive).

What is unbacked is found by rules, not by a model: held against 698 recorded
sessions, 62 of 68 finds were claims about the world and 96 in 100 sessions
had none. The rules were fitted to those sessions; on unseen ones, before the
last mending, it was 23 of 71 and 6 of 12. So nothing is searched for on such
a find alone: the agent judges. `scripts/instinct.mjs` runs seventeen requests
in ten fields and counts whether it looked, in time, and whether what was
found shows in the result.

**One thing at a time (`ProviderClient::at_once`).** A service answers many
calls at once, and a question beside the answer costs the person nothing. On
one graphics card nothing is beside, everything is in line: with a real model
on a server of one's own the two side questions made a first word of 2 s come
after 6 to 13 s. So there (a local server, unless two answers at once were
measured to come about as fast as one) the person's message goes out first and
alone:

- The agent decides itself what its request rests on. It is asked so at the
  end of the message, and says it with `LookUp`, whose fields are those of the
  side question, said shorter. The look then asks the model nothing:
  it searches and opens pages side by side, takes out of each the passages
  that say the most of what was asked (by their words, one page of each place
  first), and shows the sheets of pictures. Which pictures are the real thing
  and what sets the best apart, a side question elsewhere, is for the agent to
  judge: the ones it measures together are what its work is held against. It
  goes on some seconds after each thing asked for has something to show; what
  is slower follows with its next step.
- Pictures of all searches come on one sheet, the best first and each once. It
  is handed over when there is enough to judge by (eight different ones that go
  by the name of the thing, from more than one place), else the next search is
  waited for, 45 s from the start at most. The answer says which searches are
  still under way. What they bring comes with the next step, only what is new,
  and an answer does not end the work before the agent has seen it: a sheet it
  asked for and never saw is a drawing from too little.
- Whose target it is (`src/scope.rs`) is asked when a call comes that could
  try something. That call waits for the answer, as everywhere.
- A loosely worded message is read by the agent, not reworded before it.
- Questions that remain give way: they go out when the agent needs nothing of
  the model, and are dropped and asked anew when it does (`provider::Reach`).
- While the person types, the server reads what the next request begins with
  (`src/agent/warming.rs`). For that the start of the prompt is the same in
  every session and folder: paths stand in `<turn_context>`. Other programs
  at that server come first: it waits until none is served (`/slots`) and
  stops when one waits (`/metrics`). Where the server does not tell both, it
  reads only once, as the person begins to type. A message sent meanwhile
  waits for what is being read and goes on from there: it begins with just
  that, and a server that is stopped may forget it. Keeping several
  beginnings beside each other is the server's own work, not Meccha's:
  llama.cpp puts what it has read aside in memory (`--cache-ram`, on by
  default) or on disk (`--cache-disk`, also over a restart) and takes back
  what fits a request best.
- The LookUp call lasts as long as its look and says each search and page as
  it comes, and before the first word it is shown how far the server has read
  (`return_progress`), where it tells.

`scripts/pace.mjs --only own` holds this with a stand-in that does one thing
at a time and reads and writes at the speed of such a machine.

**Pictures (`src/research/pictures.rs`, `src/tools/pictures.rs`).** `pictures:
true` on WebSearch and WebFetch opens the pages, finds each picture's
original address (not the thumbnail), asks a wiki's own API when the site is
one, leaves out what the page itself is made of (by where it stands, where a
click on it leads, its shape, how often it is there and what it is called;
never by a list of sites), drops near-duplicates, keeps no source from filling the sheet, saves
the files untouched and returns one numbered sheet. Each address is checked
like a WebFetch.

**Compare (`crates/compare`, `src/tools/compare.rs`).** Exact measurement for
pictures, sound, text, data and folders. One reference: how close, where it
differs, the fix. Several examples: the range each property has among the
real ones, parts their makers used again (also moved or mirrored), and where
the result falls outside. `blind` puts the result among the examples in
random order for a judge. A report never calls numbers proof: a face with
its rows shifted by two pixels passed all 23 measures and was plainly wrong,
so it always sends the eye over the parts as well.

**Paint (`crates/paint`, `src/tools/paint.rs`).** A model often knows the
proportions and colors of a thing and still draws flat boxes, because flat
shapes are all it can place. A scene here is a list of forms: an outline, a
material (its tones from dark to light), how round it is, folds, lights and
strands. The painter lights them, paints at the final size and limits the
colors the way the real ones do. What is painted is the model's own drawing.
`trace` turns a real picture into such a scene to study it, or to change one
of the user's own; it is not where new work starts. `like` puts the result beside real examples. `as` paints a new
outline after a real piece: each new pixel finds the place in the real one
with the same position in its shape and the same surroundings
(`finish.rs`), so shape and colors are new and the brushwork is real. A
small model that drew flat boxes by hand reaches the real finish this way. For the
same reason a small real picture opens as layers (`layers`): an outline and
the piece it is painted after, one short line each. Opened as rows of pixel
digits, the same picture made a model give up editing and write its own flat
drawing program; the easy way has to be the good way. After painting, each
layer's inner detail is measured against the pieces of the real pictures,
and the flat ones are named. The definition loads on
demand (ToolSearch).

**The first complete answer ends the work (`src/last_word.rs`).** Up to 0.15
an answer was held against what Meccha had seen happen, a blind judge and a
list of what the best have, and the model was asked once more. Laid side by
side without names, the first answer was better in 17 of 18 pairs, and the
checks took about as long again as the work. They are gone. A turn ends with an answer, and only with one: a
reply given while a helper, a command or a monitor is awaited does not end it,
nor does a call written down as text, nor a reply cut off at the output limit.
What was said meanwhile gives way to the answer when it was only a word in
between; a report stays, and what is said later comes behind it. The same
holds for the two things that may come after an answer because the person
asked for them, a Stop hook and the automatic review of a one-shot run. Work
after an answer has no time limit of its own: each kind of news that can follow
an answer comes once, so a turn ends without one, and an answer that is there
is handed over also when the run is stopped. When
the work breaks off after something was said, that is handed over with the
names of the files changed since.

**Methods (`src/memory/methods.rs`).** When a turn's checks settle and all
pass, the harness writes down what it saw: the request, the steps in order,
the ones that failed and what proved the result. No model is asked. The
closest one is given once with similar work later, for any model, and is
settled by the checks of that turn. Local files, secrets replaced.

Beyond that and the moments above no gate enforces any of this. Every
subagent's prompt gets one line of the same method (`context::SUBAGENT_RESEARCH_NOTE`), which reaches
org workers, brainstorm generators and investigators. The researcher
subagent runs the loop on one question and returns the answer, the plan step
it changes, findings as `claim — "quote" — URL`, where prior work left off
and the most promising extensions, caveats and open questions; it has
FieldNotes. The security auditor starts from seeds: advisories, past bugs
and their fix commits, sibling code paths. The hidden mission rubric
(`autonomy::rubric`) checks each criterion the way a demanding
professional of its field would, supplying the field's standards where the
criterion states none: the stages of its pipeline that the result involves,
fundamentals first, each checkable in the artifact.

## Refusals

Every refusal of a tool call ends with one shared sentence
(`ui::DENIAL_GUIDANCE`): it is the user's decision about the action, not
about the tool, the same check applies whichever tool, script or agent
attempts it (true by construction: Script and BestOf go through
`guarded_call`, Terminal is checked as Bash, subagents never widen the
parent's mode), so the agent does not probe for another route; it continues with what is allowed, delivers
the result, and says plainly what could not be run or checked. That covers
a deny rule or `dontAsk` (`ui::rule_denial_message`), a session that cannot
ask (`ui::unattended_denial_message`, still naming what runs without
approval), the user's no in the dialog (`ui::denial_message`), the same
paths inside Script and BestOf (`tools::registry::guarded_call`), and held
actions the user denies or that fail their re-check (daemon and talk). It
is text only: no gate, detector or retry limit was added, and what is
permitted is unchanged. Live trigger: a run refused Bash tried Terminal,
Script and a subagent for the same command and used up its turn.

## Expert playbook

The `expert` skill ships in the binary (`src/skills/expert.md`, listed as
`- expert (built in): …`, replaced by any skill file named `expert`) and
holds the fuller method so the system prompt stays small: read the ask as
the expert would (field, deliverable, likeliest reading, the field's
standards supplied where none are stated, the outcome the person wants
however it is worded), look at the real thing, lay out the field's pipeline
(fundamentals, then advanced moves, depth spread evenly), write the professional checklist
(yes/no checks a demanding reviewer would apply, plus the field's known
failure modes; a few for a small job, GoalUpdate criteria for long work),
close the gaps (research the stages that depend on current tools or
practice, find reference work and what makes it good, FieldNotes), build
stage by stage from a cheap version, check against the checklist and once
as the field's harshest critic, and present like an expert (result first,
techniques by their field terms, one line per stage when the person wants
an approach, what would raise the bar further). Small work gets the
judgment silently. It names no field.

## Research playbook

The `research` skill ships in the binary (`src/skills/research.md`, embedded
with `include_str!`; listed as `- research (built in): …`, loaded under
`--bare` too, replaced by any skill file named `research`). It is
model-invocable (`Skill research`) and is what `/research <question>` runs,
with the question and the report format. Sections: start from what is known
(recall, gaps, query shape and subagent briefs), bootstrap the domain
(vocabulary, closest solved instance, primary sources, source red flags, a
working toolchain), map the literature (backward and forward references;
supported, contradicted and no-evidence kept apart; a stop rule), replicate
then extend (top-down plan, a known result with its hit rate, cheap
iterations, where prior work stops, extension and combination, the model
writing inputs for classical tools), a hypothesis log on the Memory
question and dead-end registers (checks the agent did not write for the
occasion, never weakened; three hypotheses when stuck), novelty checks by
purpose, mechanism and evaluation, the field's starting points (what a
practitioner opens first: authoritative references, the record of what went
wrong, reference work, the field's instruments, its best people; no list of
fields), field notes, building missing capabilities
(`{skills_dir}` is filled with the user's skills directory), and reporting.

## Field notes

`src/fieldnotes.rs` and the `FieldNotes` tool (record, search, read, list;
no approval needed, like Memory) keep what research learned about a domain
across projects: `<config dir>/memory/fieldnotes/<domain>/<topic>.md`, keys
slugged (`V8 JIT / type confusion` → `v8-jit-type-confusion`, at most 48
characters). A file has the memory store's note frontmatter (`domain`,
`topic`, `summary`, `updated`, `sources` with URLs only, `trust`, `status`)
and one `## YYYY-MM-DD` section per record ending in `Sources: …` (every
source; at least one is required). A URL source or a tainted session makes
the note `untrusted`; search and read return untrusted text inside
`<untrusted-data>` and taint the session. A topic is capped at 12,000
bytes; past it, record asks for a condensed rewrite (`replace=true`).
Search is BM25 over sections (`fieldnote:<domain>/<topic>#n`), optionally by
domain. MemorySearch indexes the same sections as kind `fieldnote` with
the same ids (scope `notes` includes them; untrusted ones are quoted), and
the global memory view leaves `fieldnotes/` out of its note list. The
prompt's memory part gets a `## Field notes (<dir>)` map of domains and
their topics (8 per domain, 1,500 bytes; nothing when there are none),
without dates, so it stays byte-stable. The actions stay in their own
tool rather than the Memory schema: it is small and `record` has its own
contract (sources required, condensed rewrites).

- **Search backends** (`research::backends`). A configured SearXNG instance
  or keyed API (Brave, Tavily, Exa) goes first, then the keyless chain:
  - endpoints whose operators publish them for agents without a key, each
    one stateless MCP `tools/call` over HTTP: Exa (`mcp.exa.ai/mcp`, also
    used when no Exa key is set; its keyless access is IPv4 only, so the
    client is too), Parallel (`mcp.parallel.ai/mcp`) and Firecrawl
    (`mcp.firecrawl.dev/v2/mcp`, a daily cap per address);
  - the open indexes Mwmbl and Marginalia (its shared `public` key), then
    DuckDuckGo HTML;
  - arXiv beside them for paper questions, never instead of an engine.

  The order is the measured one. Bing RSS and Mojeek
  are only used when `backends` names them: their robots.txt keeps programs
  off `/search`, Bing answers programs with pages about the query's first
  word or two, and Mojeek answers with a CAPTCHA. So is You.com
  (`api.you.com/mcp/free`, 100 searches a day), which offers its keyless
  endpoint for evaluation. Every request says it is
  `Meccha/<version> (terminal coding agent)`; none poses as a browser. A
  challenge or CAPTCHA is never solved or worked around, so the Browser is
  not a fallback for one. Parallel's optional model name is not sent. What a service says in an
  error is not repeated (third-party text); the line gives Meccha's words.
- **Which to ask, when to stop** (`research::chain`). Two backends start
  together. One that fails, is blocked, finds nothing on the asked sites or
  answers off topic is replaced at once by the next; when nothing useful
  came for 1.5 s another is started. After the first good answer the rest get
  900 ms, so a slow engine is named (`slow, not waited for`) and not waited
  for. Three off-topic answers end the search (the query is likely the
  problem), as do 12 s. When two good answers lack a distinctive term of the
  query (a quoted phrase, a word with digits: version, year, id, error code)
  one more engine is asked, once.
- **On topic.** An answer counts when one of its first five results covers
  more than 40% of the query's words (title, excerpt, URL; common English
  endings ignored, Chinese, Japanese and Thai compared by character pairs)
  and is not a site's front page, unless the query is one or two words. Results of
  an engine that missed are left out when another did not; when
  no engine passes, the results are still shown, under a note that they may
  be off topic, and are not cached.
- **Health.** A CAPTCHA or challenge page, HTTP 202/403/429 or a service's
  "rate limited" message is a block (cooldown 60 s doubling per strike, cap
  30 min, ±20% jitter, longer when `Retry-After` asks for it, up to a day);
  an empty page or network failure is a soft strike (20 s base). Requests to
  one backend are at least `min_interval_ms` (1.5 s; 0.4 s for the agent
  endpoints) apart per process. A success resets it. A blocked backend is
  left alone until its cooldown ends; one with a soft strike only moves to
  the end of the line, so searches work again as soon as a dropped
  connection is back. When none answered, whatever the mix of
  reasons, the error says so and that it means nothing about the query.
- **Sites.** `allowed_domains`, `blocked_domains` and `site:` words in the
  query become one filter (a URL or `www.` is cut to its host), sent the way
  each service takes it and applied again to what comes back. A negative
  number (`-16 LUFS`) goes to engines with search operators without its
  sign, which they would read as "leave out 16". Words are never quoted or
  added on the user's behalf.
- **Results.** Merged by URL identity (scheme, `www.`, trailing slash and
  tracking parameters ignored), ranked by reciprocal-rank fusion (so several
  engines agreeing rises) times the share of the query covered (×0.4 to ×1,
  full from 60%) times a source weight: registries, standards, language docs
  and paper archives ×1.5; project repositories and the project's own site
  ×1.4; docs-shaped hosts and paths ×1.3; governments, universities and
  treaty bodies by their reserved domains (`.gov`, `.edu`, `.int`, `.gov.uk`,
  `.ac.jp`, …) ×1.25; a front page for a query of three words or more ×0.7;
  known content farms ×0.45. Ties break on URL. The snippet is the passage
  of the engine's excerpt with most of the query's words (320 chars). Each
  result shows `via <engines> · <date>`. The `Sources:` line says which
  engines answered and which were blocked, failed, slow or cooling down.
- **Registry routing.** A package question ("serde crate", `pip install x`,
  `npm i x`, `go get m`, or a dependency this project locks named with a
  word like version/docs/upgrade) adds a `Package (<registry>)` block from
  crates.io, PyPI JSON, the npm registry or the Go module proxy: latest
  version, release date, docs, repo, and the version this project locks.
  A crates.io page URL given to WebFetch is answered from the API (the page
  needs JavaScript).
- **Deduplication.** A near-identical query (same terms, or Jaccard ≥ 0.8)
  in the same session within 30 minutes returns the earlier results with a
  note instead of searching again.
- **WebFetch.** HTML becomes Markdown of the main content (a forgiving
  tokenizer, `<main>`/`<article>` or readability-style paragraph scoring,
  navigation, sidebars, cookie banners and link-heavy chrome removed;
  `raw=true` keeps everything). Pages up to 16,000 chars come back whole;
  larger ones return an outline with char offsets plus the BM25-best
  sections for `prompt` (about 9,000 chars), or the first 12,000 chars
  without one. `offset`/`limit` read any part. Every partial view ends with
  a footer saying what was shown and how to get more. GitHub `blob` URLs are
  read raw; PDFs are read with a small pure-Rust text extractor (FlateDecode
  streams, `Tj`/`TJ`), or a message says the PDF has no extractable text and
  where to look instead. Cross-host redirects are returned, not followed.
  Documentation pages are probed once for `llms.txt` (site root, then the
  first path segment) and the note lists the index entries that best match
  the prompt.
- **Cache.** `research/` in Meccha's own place for a project (a directory with `.git` or
  `.meccha`), else `<session>/research/`. One pretty-printed JSON file per
  key, named `<readable-slug>-<fnv1a64>.json`, written atomically; a damaged
  file is a miss. `pages/` hold `url`, `final_url`, `fetched_at`,
  `validated_at`, `ttl_secs` (24 h), `etag`, `last_modified`,
  `content_type`, `title`, `text` (the extracted Markdown), optional
  `full_text` (raw fetches) and `session` (root session id). Within the TTL
  a page is served from cache; after it, a conditional GET (`If-None-Match`,
  `If-Modified-Since`) and a 304 renews it. `searches/` hold `query`, `key`
  (sorted unique terms), `fetched_at`, `ttl_secs` (24 h; 1 h for
  latest/current queries), `dep_versions` (`name@version` of locked
  dependencies the query names: a lockfile change invalidates it),
  `backends`, ranked `results` and the `registry` block. A search cache hit
  says `Cache hit: results from 3h ago`; a page says `Fetched: cache, …`.
  All files carry `"schema"` (1; 2 for searches, so results ranked by an
  older version are not reused) and `"kind"` so other tools (MemorySearch)
  can index them.
- **Fetched-content record.** Every fetch in an agent tree (the root
  session and its subagents) is recorded with how it was made, its status
  and its text: WebFetch pages (text in the cache; a failed fetch is
  recorded with its HTTP status), and Bash commands that fetch. A command
  fetches when it runs `curl`, `wget`, HTTPie (`http`/`https`), `xh`,
  `aria2c`, `lynx`/`w3m`/`links`, PowerShell `Invoke-WebRequest`, or an
  interpreter (`python`, `node`, `ruby`, …) whose inline code names an HTTP
  library (`requests.`, `urllib`, `httpx`, `fetch(`, …); its URLs are the
  literal `http(s)://` URLs in the command (none with `$` expansion). The
  status is the last `HTTP/x NNN` line, curl's `returned error: NNN`,
  wget's `ERROR NNN`/`awaiting response... NNN`, the `-w %{http_code}`
  output, or an error page's `<title>` (404/not found); else the exit code
  decides. A command with several URLs records each with the shared output
  and no status. Successful shell fetches also enter the observation log as
  untrusted web content with the URL as source, so `{"url","quote"}`
  evidence resolves against them; failed ones carry no page text.
- **Pages of the browser.** A page the Browser tool looked at is a fetch as
  well: its address, the status its document was answered with (Chrome's
  navigation entry, asked for in the look that is taken anyway) and the
  whole view, not only the part the reply had room for. What stood on it
  earlier in the session can still be quoted. `read`, a script's value and
  `fetch` add their text to it. A page that answered with an error is a
  failed fetch.
- **Missing pages.** A 404/410 (WebFetch error, or a lone-URL shell fetch)
  names the closest link already present in a page this session fetched:
  same host (ignoring `www.`), path words and numbers compared as a
  multiset (Dice ≥ 0.8, at least two shared), shortest on a tie. Links are
  bare URLs and `href`/`src` attributes resolved against the page. When
  there is none, WebFetch reads the error page and up to three folders above
  the missing one (same host, same guarded client, at once, 4 s) and lists
  up to five links found there that share a word with the missing page's
  name. No search service is told the URL. Generic path similarity; no site
  knowledge.
- **Citation check.** Every final answer of every agent (main and
  subagents, any type) is checked when it cites URLs: each cited URL must
  have been fetched successfully by this agent tree (any tool) and each
  quoted passage (12+ chars in double quotes on the URL's line) must appear
  in what was fetched from one of the URLs on its line, the page's title
  included (letters and digits alone are compared: case, punctuation,
  spaces, Markdown, link addresses, tags, CDATA and HTML entities are
  ignored; an ellipsis splits it into ordered parts). A quote found only in another fetched document is
  flagged `quote found in <other URL>, not in the cited URL`; a URL whose
  every fetch failed is flagged with its status and method (`HTTP 404 via
  Bash (curl)`), unless the line itself names that status: then the error is
  what is reported; a URL never fetched is flagged as possibly invented, or as
  only seen in search results or tool output. Flags name the fetched page
  that has the quote and a close link when there is one. Not citations:
  URLs in fenced code blocks; loopback, private-network and reserved
  example hosts unless this session fetched from that host (by the browser:
  that very page). Answers without
  `http` cost nothing; answers whose only citations are bare links in a
  session that fetched and searched nothing are not checked; answers under
  an output schema are not checked.
  - **Correction round.** Before the turn ends, flagged problems go back to
    the model once per turn as a `<citation_check>` harness note (shown as a
    "Citation check" system note); the model fixes the answer and the turn
    ends normally. Bare links that a tool result or the user showed are
    listed in the footer but not sent back (not invented). No further
    rounds, whatever the second answer says.
  - **Footer.** Under the main agent's final answer, whenever the answer
    had checkable citations: `Citation check: N sources cited; X of Y quotes
    found in pages fetched this session.` plus `Nothing flagged.` or a
    `Flagged (verify or drop these claims):` list. Shown even when clean,
    so the user can tell a checked answer from an unchecked one; never
    shown for answers without citations. It prints as a muted note (a
    warning glyph and one row per claim when flagged) and is appended to
    the turn's `result` text (headless output). Subagent reports get the
    same footer, checked with the subagent's own conversation, for the
    parent to read. The main agent checks one claim with `WebFetch`
    `quote` (no network). The research agent is asked to write findings as
    `claim — "quote" — URL` so the check applies.
- **Research agents never queue.** An Agent call for a research-type agent
  (`researcher`, or any agent whose name contains "research") does not start
  when it would wait for a model slot (background: no free slot; foreground:
  others already waiting). The tool result says so and tells the model to
  research inline.
- **Config** (`research` in the config file, all optional): `searxng_url`,
  `brave_api_key_env` / `tavily_api_key_env` / `exa_api_key_env` (or the
  literal `*_api_key`), `backends` (the only keyless ones to use, in order:
  `exa`, `parallel`, `you`, `firecrawl`, `mwmbl`, `marginalia`,
  `duckduckgo`, `bing`, `mojeek`), `search_ttl_hours`,
  `page_ttl_hours`, `min_interval_ms`, `boost_domains`, `penalize_domains`.
  Meccha only reads it.
