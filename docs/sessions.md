# Sessions and memory

## Sessions

- Every agent session is appended as JSONL: a `meta` record, `message` records with timestamps, optional `title`, `summary`, and `snapshot` records.
- Session ids are UUIDs. `--session-id` lets automation choose one for new sessions or forks (letters, digits, `-` and `_`; a UUID keeps them unique).
- Titles default to the first user prompt (80 chars); `--name` overrides.
- `--resume`/`--continue` load message history and continue appending to the same session. `--fork-session` copies history to a new id with `parent_id` set in the transcript metadata and session listings.
- `--no-persist` keeps history in memory only. `/clear` ends the old transcript and creates a new session.
- `/compact` calls the model with a transcript summary prompt (bounded by context window), emits `PreCompact`/`PostCompact` hooks, and replaces older history with a `<conversation_summary>` user message (the user's requests verbatim, the files edited, and the model's summary) followed by the most recent messages kept verbatim, then saves a snapshot/summary. It refuses to compact when there are 2 or fewer messages.
- Auto-compaction runs before a model call when the estimated request (system prompt, history, and tool schemas) exceeds 80% of `context_window`. If the summary request fails, it falls back to dropping older messages without a model summary; long tool outputs are trimmed as a last resort. Subagents compact the same way.
- Checkpoints: `Write`, `Edit`, `MultiEdit`, and `NotebookEdit` back up the previous file (or record a newly created file) under the session `.files/` directory. `/undo` restores the most recent checkpoint; `/rewind N` rolls back the newest `N` file checkpoints in reverse order; `/checkpoints` lists them. A file that did not exist before is removed. Files that changed after Meccha's edit (by you or another program) are left alone and named.

`/undo` and `/rewind` cover file changes made since version 0.10.1. What a shell command deleted or changed comes back too; what cannot (for example a file of over 64 MB written over in place) is named with the reason. So does what it did in git: commits, branches, stashes, what was staged, a merge that was given up, also a deleted `.git`. What was pushed stays pushed, and if you committed or staged something since, git is left as it is.
Keys, passwords and browser profiles are never copied, and in your home folder only what a command names is.

Copies that no change needs any more stay until you say otherwise: Meccha mentions them once when they take up much room, and `/tidy` deletes them after asking. Sessions that are open are left out.

Subagents log to `transcript.jsonl` under the session's folder as they run, so one that was cut off can go on; the live view keeps only the recent part.

## Incognito

`meccha --incognito`, or **New incognito chat** in the desktop app, starts a session of which nothing stays on this computer. It gets a settings folder and a folder for temporary files of its own, and both are deleted when it closes, also after a crash.

- Gone when it closes: the conversation, what Meccha noted in its memory, lessons, rules and skills made in it, screenshots and recordings it kept for itself, the browser's history and logins, permissions given with "always".
- Goes along: your settings, connection, skills, agents, rules and plugins. What you change of them in the session goes when it closes.
- Not there: earlier sessions, Meccha's memory, and the logins of its browser. A project's own `MECCHA.md` and shared notes are read, and nothing is written to them.
- Stays: files Meccha makes or changes in your folders because you asked for them, and what programs other than Meccha keep.
- The model's provider receives your messages as in every session.
- An incognito session cannot be resumed, and nothing goes on in the background after it.

Where the computer is switched off in the middle of it, what was left is deleted the next time Meccha starts.

## Memory

Memory sources, in load order:

1. User: `~/.config/meccha/MECCHA.md`, `~/.config/meccha/rules/*.md`.
2. Project: for each ancestor directory from filesystem root to `cwd`, `MECCHA.md`, `AGENTS.md`, `.meccha/MECCHA.md`, `.meccha/rules/*.md`, and the index of Meccha's own notes on that folder (and of a `.meccha/memory/` it brings along).
3. Extra directories from `--add-dir`: their `MECCHA.md` and `AGENTS.md`.
4. Local: `<ancestor>/MECCHA.local.md`.
5. `SessionStart` hook `additionalContext`.

Memory is capped (60 KB per memory file, 160 KB total) to protect context. For long-running work, keep always-loaded memory short and use the topic memory store: compact knowledge notes, one file per topic, with `INDEX.md` as a small map of topic, summary, and tags. What Meccha notes about a folder by itself is kept under its config directory (`projects/<folder>/notes-…/`), not among your files; a `.meccha/memory/` you or your team put in a project is read where it is, and written to when git tracks it. Notes that earlier versions left in a project move over once. What you ask Meccha to remember is at hand in every later session in that folder. The index loads automatically; topic files stay on disk and the agent reads or greps only what it needs, so memory can grow across long sessions without filling the context window. Short-term continuity uses the conversation, compaction, and the persisted mission/task ledger. Per-agent memory lives beside it in `agent-memory/<agent>.md`.

### A brain for long work

Research, a hard proof, an invention, a big game: work that goes on for days gets a brain. It keeps ideas, experiments, results, dead ends and decisions, and how they hang together: what rests on what, what supports it, what speaks against it. When something turns out wrong, Meccha knows at once what else has become doubtful.

A mission begins one by itself, and so does a chat that has become so long that it was summed up. When you come back to such work in a new chat, Meccha opens its brain before it starts. You can also ask for one ("start a brain for this, call it Turbine") and open it again in any later chat, in any folder, by its name. Two can be used side by side, and joined.

What a brain learned is of use to other work too: a chat in another folder finds what has a source, what was tried and did not work, and the results and methods that hold, and is offered them when what you ask for is close to it. Everything else stays in the folder it was begun in: what the work was for, ideas, plans and notes, and what was put down as being about a person or a customer. Meccha says how much more there is and in which folder; ask for that brain by its name to work with all of it. Codes and passwords in it are shown only in the folder it was begun in; anywhere else Meccha says that something is left out and where it stands. Is a brain to stay in its folder altogether, say so ("this stays in this folder"), or press **Keep it in its folder** in Memory. Meccha does not recognise the name of a person or a customer inside a result, or in the name that you or Meccha gave the brain ("Berger garden"): both are shown in other folders. For such work, keep the brain in its folder.

It lies in `brains/` under the config directory, on your machine only.

### Lessons

A lesson is something you tell Meccha to keep for good:

```bash
meccha evolve --lesson "Integration tests need a local model server on port 8731."
```

or in a session, with `#` or `/learn`:

```text
/learn Integration tests need a local model server on port 8731.
```

Lessons are plain lines with their date in `notes/feedback.md`, in the same place as Meccha's other notes on the folder. `/memory` shows, changes and forgets them, and makes one hold everywhere.

### What you say in passing

With **Remember by itself** on (Settings, or `/config`), you do not have to ask for it. "Anything for customers in French", said while you want something else, is kept in your own words and holds in later chats, for helpers too: everywhere when it is about you, in this folder when it is about the project. Meccha goes through what you wrote once you have been quiet for a while, keeps what goes on holding and says so. A chat that begins before that is given your last messages as they are. When you change your mind, your newest word counts and the older one stays readable under it.

With **Merge what is twice** on, what is remembered twice becomes one in the same quiet moment, also in other words. Each wording stays readable with its date and source (`/memory read ID`, or the card in the app), two that contradict each other are marked and never merged, and different numbers, names or a "not" always keep two apart. A code or a password said in passing (“the code for the door is 4417”) is not kept in this way and not handed to the next chat, and when the model wants to write one down with its memory tool, it is asked first whether you wanted that: it decides, and `/memory` shows and forgets it; ask for it, and Meccha still finds it in what was said. It is known by its words (code, PIN, password, in several languages), in the same sentence or the next; a number that nobody calls a code is not recognised. In the app, Memory shows what came by itself since yesterday, to change, take apart or forget. `/memory undo` takes the last round back, `/memory apart ID` takes one apart, and `/memory tidy` does it now. In `settings.json` the two are `"memory": {"remember": true, "tidy": true}`.

How to turn a session into a skill is in [Plugins and skills](plugins-and-skills.md#from-a-session-to-a-skill).
