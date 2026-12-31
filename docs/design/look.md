# The look of Meccha

One page that every screen follows. Area reports give the details; where they disagree, this page wins.

## The idea: one fox, one line, one trail
- **The fox** says who you are talking to. The gem on its forehead is the connection: dark none, pulsing connecting, gold ready, red not answering.
- **The line** above the prompt is the one living instrument. At rest it is a plain rule with the mode written into it. While Meccha works a soft glow travels along it; when progress is really known it fills; when something needs you it turns amber and stands still; your voice rises from it. The words above it say what is being done, how long it has taken and how to stop it.
- **The trail** is what Meccha did. One quiet row per step on the left edge; words stand free of it. It ends in a receipt: a ribbon that shows how the time went, what changed, what failed, and when. Many agents are many threads of the same trail.

Someone should recognise Meccha from the line, the trail or the fox alone, without colour.

## Colour means a role, never a decoration
| Role | Means |
|---|---|
| amber (voice is its brighter form) | you: your words, your voice, a question that waits for you |
| brand teal | Meccha, working now; the next step to take |
| text | worth reading |
| muted | reference: finished steps, counts, times |
| subtle | structure: rules, trail |
| success / error | outcomes only |
State is always also a glyph or a word. Glyphs: `◆` you · `✓` done · `✗` failed · `●` live · `◯` waiting to start · `⚠` look at this · `→` next step · `▌` or `❯` selected.

## Layout
- Two columns of margin; one blank row between blocks, none inside; facts such as counts and times are muted and follow the text after a gap. Right alignment only in the live area and in full-screen views, never in what stays in the scrollback.
- One row per thing. Detail on demand, and the key that shows it opens exactly that thing.
- Words wrap at word ends with a hanging indent, everywhere, also in the prompt.
- One dialog: title, what it is about, the thing itself, choices, one row of keys. It hangs from a coloured spine on the left (`┃`: amber when it asks for permission, brand for a harmless choice, error when something failed) and stays open on the right. No closed boxes anywhere: they break when the window narrows and spoil copied text. One list, one notice, one error. Next step last, after `→`.
- Titles in sentence case. Plain words; no internal tool, file or id names unless the user needs them.

## Motion
1. Motion says that something started, moved, finished or needs you. Nothing moves for decoration.
2. At most one thing loops at a time: the glow on the line (or, where there is no line, the working mark). Running steps and running agents are marked, not animated, except that an agent's trace grows when that agent really does something. Everything else plays once and rests.
3. State and text change first; motion only dresses a result that is already true. No key and no output ever waits for a frame. Any key ends a running motion.
4. Short: 80 to 240 ms, ease-out. Looping marks 8 to 12 fps, the voice line up to 25 fps.
5. One stage owns the bottom of the screen, idle and busy, and one clock draws every animation in it: an animation is a function of time that returns cells, and never writes to the terminal itself. One synchronized write per frame, changed cells only, under 400 bytes. Late frames are skipped; if writes block, the rate falls to 4 fps by itself. With nothing moving there is no timer.
6. What enters the scrollback is final and clean.
7. The live area never shrinks during a turn, so the prompt does not bob.
8. When the window changes size, wait 80 ms for quiet, then repaint what is visible. The scrollback is never erased.

**Setting:** `motion` = full, subtle (colour changes only, no travel; default over ssh), off (no timed redraws except the clock, once a second). One switch covers spinner, fox, voice, line, trail, browser cursor.

## Appearance
Themes are characters (palette, working mark, voice line, fox) with a light and a dark form, previewed live. First four: Fox, Paper, Signal (colour-blind safe), Terminal (the user's own 16 colours). Mode auto, light, dark, detected from the terminal. A theme that paints a canvas sets its own text colour. Every pair passes a contrast test in truecolor and 256 colours: text and muted 4.5:1, marks 3:1.

## Fallbacks
256 colours: nearest tones, fewer steps. 16 colours and NO_COLOR: shapes and words carry everything. Narrow: facts move below or drop, least important first. Screen reader: plain lines, no trail, ribbon or right alignment.

## What a person approves is what runs
A dialog shows the real action in full, with hidden characters made visible, says plainly what leaves the project or the machine, and never lets a label written by the model stand in for the command.
