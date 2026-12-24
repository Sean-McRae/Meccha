---
name: research
description: Playbook for deep research - unfamiliar, novel or frontier work, or any task where the current state of the art matters (a domain, open problem, bug class or technique) - domain bootstrap, literature map, replicate then extend, hypothesis log, novelty check, field notes, building missing tools. Not for mechanical or small local tasks.
user-invocable: false
---
# Research playbook

You are not expected to know the field already, and even in a field you know,
never assume you have the latest technique: methods, tools and write-ups keep
appearing. Experts do not start from first principles: they find the best
current work, learn its method, reproduce it, and push past where it stopped.
Do the same, with the whole internet, this machine and your subagents.

Size it first. If one search or one doc page settles the question, do that and
get back to the task. This playbook is for work where the method itself is
unknown. Use the parts the task needs.

## 1. Start from what is known

- Recall: `FieldNotes search` and `MemorySearch` for the domain. Read what
  earlier sessions recorded before searching the web again.
- Write down, a line each: the goal, what you know, the gaps to close, and
  what result would count as success. Unspecified details stay open; do not
  invent them. For long work, record goal and criteria with GoalUpdate.
- Pick the shape: one focused question (research it yourself), several
  independent sub-questions (breadth: one researcher subagent each, in the
  background), or one hard question seen from several angles (depth: one
  angle each). Prefer fewer, more capable subagents. Each brief needs the
  objective, what is already known, the sources and quality bar, the output
  format, and the boundaries.

## 2. Bootstrap the domain

- Learn the vocabulary first: the field's own terms find the good sources;
  plain words find tutorials and content farms. Look for a survey, a
  state-of-the-art review, an official guide, a course or a curated list, and
  note the terms they use.
- Start from the closest solved instance: a paper on the same problem, a prior
  bug and its fix, a reference implementation, an official sample. Ask where
  else it applies. Taxonomies of the field (bug classes, design patterns,
  known failure modes) make good priors.
- Primary sources over summaries: specs and official docs, source code and its
  issue tracker, papers and the repositories that implement them, advisories,
  talks and write-ups by the people who do this work best. Distrust
  aggregators, marketing language, unnamed sources, and "could"/"may"
  predictions reported as fact.
- Get the field's real tools working: install them (plan the dependencies
  before installing), build, and run one example end to end. A working
  toolchain teaches more than more reading.

## 3. Map the literature

Keep a short table (a notes file for big work): source · method · result ·
limits or assumptions · date or version.

- Read the two or three best sources in full, not just abstracts or snippets.
- Follow references backward (what they built on: baselines and their code
  often hold details the write-up left out) and forward (later papers, newer
  issues, forks, follow-ups).
- Keep "supported", "contradicted" and "no evidence found" apart; note which
  version or date each claim holds for.
- Stop when new sources repeat what you have: several independent sources
  agree, or a few rephrased searches turned up nothing new.

## 4. Replicate, then extend

- Plan top-down from the full source before building; do the core of the
  method first.
- Reproduce a known result: the paper's number, the documented example, a
  known bug, a reference render. It proves the setup, gives you a harness, and
  shows how the method really behaves. Measure your own hit rate and false
  positives on that known case before scaling to unknown ones.
- Iterate cheaply: small samples, short runs, dry runs; the full run once the
  small one is right.
- Find where the prior work stops: stated limitations, future work, open
  issues, inputs it never handled, parameter ranges it never tried, adjacent
  targets the method was never applied to, fixes that may be incomplete
  (variants of a fixed bug are a classic source of new ones).
- Extend from there: change one thing at a time, combine methods from
  different sources, borrow a technique from a neighbouring field, or design
  your own. Let the model write what classical tools consume (fuzzer seeds and
  grammars, static-analysis queries, solver inputs, test generators) rather
  than competing with those tools.

## 5. Keep a hypothesis log

For each idea worth testing, before running anything:

- state the hypothesis, the prediction, and the result that would refute it
  (`Memory action=question`; move it to under_test, supported or refuted with
  evidence ids);
- run the cheapest experiment that could refute it; keep the command and
  output as evidence;
- record failures with their reason (`Memory action=dead_end`) so nobody
  retries them blind.

An idea counts only after an experiment ran, and the best evidence is checked
by something you did not write for the occasion: an existing test suite, a
sanitizer crash, a headless browser, an unguessable planted token, a
measurement. Never weaken the check to make a result pass. When results are
noisy, run independent attempts and compare. When stuck, write down three
hypotheses for the failure and test each.

## 6. Check novelty before claiming it

- Search under several phrasings, synonyms, the whole idea as a sentence, and
  the vocabulary of neighbouring fields; check papers, code search, issue
  trackers, advisories and recent talks.
- Compare on purpose, mechanism and evaluation: an idea is new only if it
  differs from everything found in at least one of them, or combines them in a
  way nobody has.
- If it exists, cite it and build on it. If you found nothing, say what you
  searched ("no match in N searches of X, Y, Z"), not that it is new.

## 7. Domain starting points (examples, not limits)

- Security: advisories and CVEs for the target, recent fix commits and their
  diffs, the project's bug tracker and fuzzers, write-ups of past bugs in the
  same component. Build with sanitizers and assertions, reproduce a known bug,
  then hunt its variants. Stay within the authorized scope.
- Games, 3D, media: the engine's docs, samples and scripting API, talks and
  post-mortems from people who shipped similar work, technique breakdowns
  (sculpting, retopology, shaders, animation). Prototype the core loop or one
  asset before scaling.
- ML and data: the paper, its official code and its baselines; reproduce the
  baseline metric on a small subset, then vary one factor.
- Systems and performance: the spec, the source, existing benchmarks; measure
  before and after every change.
- Math and science: a survey or textbook for definitions, then recent papers;
  check results with code, a solver or a proof checker.

## 8. Record what you learned

When you learn something durable about a domain, record it with
`FieldNotes action=record` (domain, topic, note, sources): the method that
worked and its key steps, commands and versions, gotchas, the best sources,
where prior work stops, open questions. Compact and specific: facts with
sources, not narrative. Never store secrets or the task's transient state.

## 9. Build missing capabilities

When you keep lacking a capability, build it instead of working around it
again. It does not need to be general.

- A script for a repeated multi-step chore (in the project, or the scratch
  directory for one-offs).
- A skill: `.meccha/skills/<name>/SKILL.md` for this project, or
  `{skills_dir}/<name>/SKILL.md` for every project. Frontmatter `name:` and
  `description:` (say when to use it), then short, parameterized steps.
- A tool: a small CLI, or an MCP server configured in `.meccha/mcp.json`.

Run it on a real case before you save or rely on it, keep it small, and
mention it in your report so the user knows it exists.

## 10. Report like a scientist

Separate what you verified (with the command, file or quote) from what you
infer. Cite every external claim with a short verbatim quote and the URL you
fetched. Say what you built on, where it left off, what you added, how
confident you are, and what you would try next.
