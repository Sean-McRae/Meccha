# The terminal

Meccha's interactive mode is an inline terminal UI: one calm, left-aligned column in your normal scrollback, with live state redrawn in place at the bottom. The full contract is under [How Meccha is built](design/README.md).

- **Welcome** — a compact card with the version, model and provider host, working directory and git branch. With no usable provider it says so and tells you how to fix it; in a project without `MECCHA.md` it suggests `/init`.
- **Prompt** — a `❯` prompt under one line with the permission mode written into it. It is the same prompt whether Meccha waits or works: same keys, history, menus and voice. The line turns pink for `!` shell mode and lavender for `#` memory mode. Words wrap at word ends. A large paste is one unit, shown as `[Pasted text #1 +150 lines]`, and `↑` brings it back whole, also in a later session. `Ctrl+X Ctrl+E` opens the draft in your `$EDITOR`.
- **Transcript** — every tool call uses one grammar: `● Verb(target)` with paths relative to your project, then `⎿` and a one-line summary (`Read 214 lines`, `Updated src/x.rs with 3 additions and 1 removal`) and at most a short preview. Edits show numbered diffs with colored bands and word-level emphasis. The bullet turns green on success and red on failure. Long output collapses to `… +N lines (ctrl+o to expand)`.
- **The line** — while Meccha works a soft glow travels along the line above the prompt, and the row over it says what is being done, how long it has taken and how to stop it (`Reading app.py … 12s · esc to stop`). When progress is known the line fills; when an answer is needed it turns amber and stands still; while a request waits to be retried it runs out with the countdown. Everything is redrawn in place and never clutters scrollback.
- **Agent panel** — while subagents work, a compact panel under the composer lists them one row each: status, a short name, what it is doing right now (`Reading parser.py`), and `elapsed · ↓ tokens`. Queued agents read `queued #3`, agents waiting on their own children `waiting on 2 agents`; finished ones flash `✓` and collapse. With dozens of agents the panel shows the most relevant and sums up the rest (`+42 queued · 17 done`). Press `↓` on an empty composer to move into the panel, `↑`/`↓` to select, `Enter` (or a click) to open that agent's full session live, `Esc` to go back; selecting `main` opens the transcript.
- **Subagents** — each subagent prints one finished block (`⎿  Done (8 tool uses · 41s)`) when it completes; parallel subagents never interleave. `/subagents` opens a full-screen browser: arrow to any subagent and press Enter to read its entire session.
- **Transcript viewer** — `Ctrl+O` opens the whole conversation full screen with every tool input and untruncated output. Arrow between tool calls, Enter to expand one or open a subagent's session, `/` to search, `Esc` to return. History survives `/compact`.
- **Dialogs** — permission and question dialogs are arrow-key menus that show exactly what will happen (the command, or a diff of the edit), hang from a line on the left (amber when permission is asked) and erase themselves after you answer. `Esc` (or "No" with no note) stops the turn so you can say what to do instead; typing a note denies with feedback and lets Meccha continue. Subagents ask through the same dialog.
- **Steering** — type while Meccha works and press Enter to steer the running turn. Your words reach it at once: it holds its hands, the reply being written ends there, and it goes on from what it had with what you said. What waits is listed above the line; `/commands` run when the turn ends. After an interrupt your messages stay separate: `Enter` on an empty prompt sends the first, `↑` edits the last.
- **Pickers** — bare `/model`, `/appearance`, `/permissions`, `/resume` and `/rewind` open arrow-key pickers; `/config` and `/memory` open a page.
- **Resume** — `meccha -c`, `meccha -r`, and `/resume` replay the last exchanges so you can see where you left off.

## Keys

| Key | Action |
| --- | --- |
| `Enter` | Send (or steer a running turn) |
| `\` + `Enter`, `Alt+Enter`, `Ctrl+J` | New line |
| `Esc` | Interrupt a running turn · press twice to clear the input |
| `Ctrl+C` | Interrupt or clear · press twice on an empty line to exit |
| `Ctrl+D` | Exit on an empty line |
| `Shift+Tab` | Cycle permission mode (default → accept edits → sandbox, where the system has one → plan) |
| `Ctrl+O` | Open the transcript viewer |
| `↓` (empty input, agents running) | Move into the agent panel · `↑↓` select · `Enter` or click to view · `Esc` back |
| `Ctrl+G` | Go to what needs you: a question, a held action, a finished mission |
| `Ctrl+T` | Talk, once `/voice` is set up · again (or `Enter`) to finish · `Esc` to cancel |
| `Ctrl+R` | Search history |
| `Ctrl+L` | Clear the screen |
| `Ctrl+X` `Ctrl+E` | Edit the draft in `$EDITOR` |
| `Ctrl+W` `Ctrl+U` `Ctrl+K`, `Ctrl+Y` | Cut a word, to the line's start, to its end · put it back |
| `Ctrl+_` | Undo |
| `Alt+←` `Alt+→` | Move by words |
| `?` | Shortcuts |
| `@` | Complete a file path |
| `!` | Run a shell command (its output is shared with Meccha) |
| `#` | Remember a lesson |

`/appearance` changes the theme, the background and how much moves, with a live preview. Everything a `/` command does is in [Commands](commands.md#slash-commands).

## Prompt polish

Loose prompts ("make the stats thing better its kinda bad") become precise ones ("Improve stats.py: fix any correctness bugs or edge cases in the existing code and clean up the implementation, without adding new features.") before the agent sees them. Polish keeps what you want to end up with (an answer, an approach, a change, a finished thing), however you worded it. You never need a field's vocabulary: the agent works as the field's expert on every request, walking its whole pipeline with each stage's fundamentals before going deep, researching what may have moved, and checking the result against the field's checklist, while small work stays a short answer. The polished text is shown under your message (`⎿  Polished · …`), and the agent receives both it and your original. Slash commands, short replies and already-clean messages pass through untouched; an error, or a rewrite that takes longer than 4 seconds, sends what you typed. What you type while Meccha works goes in at once, as typed; its polished reading joins it when it is ready, and nothing waits for that. `/polish preview` shows the rewrite first so you can send, edit or discard it; `/polish off` turns it off. Settings live under `polish` in the config (mode, `model`, `timeoutSecs`).

## Voice

Type `/voice` once. Meccha tells you what speech model it needs, how big it is, where it comes from and under which license, and asks before downloading it. After that:

- **`Ctrl+T` starts, `Ctrl+T` or `Enter` finishes.** Or hold it while you speak and let go.
- **Your words appear in the prompt as you speak.** Muted words may still change; the others are settled. When you finish they are ordinary text at the cursor: edit it, then press `Enter` to send. Words Meccha was not sure of are underlined, and `Tab` takes you to them.
- **A filled `●` means the microphone is open.** `○` means it is not. Your voice rises from the line above the prompt as bars, scaled to how loud you speak.
- **Keep typing whenever you like.** Any key finishes the dictation and then does what it always does. `Esc` cancels only the dictation, never the running turn; `Ctrl+Y` puts the cancelled words back.
- **It works wherever you write text**: while Meccha works (to steer it), in the answer to a question, in the note on a permission. Speaking never approves anything by itself.

Speech is recognized on this machine and no sound leaves it. The text goes to your model provider when you send it, like anything you type. `/voice settings` picks the microphone and language, turns the waveform off, or sends as soon as you finish; `/voice off` turns voice off. The settings live under `voice` in your own config, never in a project's.

**Meccha's own voice.** In `/talk`, and wherever else it speaks, Meccha speaks English with a voice that sounds like a person: Everly. It asks once before it downloads it (72 MB with 29 more voices, from huggingface.co); after that it needs no internet, and no text leaves this machine. Until then, and in every other language, your system's voice speaks. `/voice settings` changes who speaks and how fast, `system` among them. Outside a session: `meccha voice --download-voice`, `--set-voice NAME`, `--set-speed 1.2`, and `meccha voice --say "Hello." --out hello.wav` writes what it says into a file.

Limits: voice stops after a minute without speech. Words spoken into the middle of a sentence keep the capital letter the recognizer gives them. Letting go of a held `Ctrl+T` is noticed at once in terminals that report key releases (the kitty keyboard protocol) and half a second later in others, tmux included; a system with key repeat turned off can only tap it.
