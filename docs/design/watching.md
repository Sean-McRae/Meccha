# Watching along

`Watch` with `live` sees something as it happens, beside everything else: the
person's camera, a window, a screen, a film, a stream. `crates/watch`
(`along.rs`, `stream.rs`) has the pictures and what moves in them;
`src/tools/watch/` has the rest.

```text
source ──> eye ──(something is worth a look)──> looker ──> the person
(Views)    every picture, no model              the model   └─> the agent
```

**The eye costs nothing.** A thread of its own sees every picture, holds each
part of it against itself a tenth of a second ago and knows its usual unrest:
the noise of a camera and somebody's breath are no movement. It decides only
when a look is worth it. For something that is waited for, that is 0.75 s
after a movement began: earlier a hand that goes up is no wave yet. For
remarks it is the end of a scene or of a sentence. Where nothing changes and
nobody speaks, no model is asked: the eye goes on seeing every picture, and
looks again with the first movement. That nothing moves for some time can be
waited for as well (`still`), and the program sees that itself.

**The looker judges.** It is the person's own model, in the lane for side
work, without thought: one small sheet of six pictures with their times, what
was seen last, what was just heard, what is measured, and one plain question.
"Is this what is waited for: a person waves an open hand? Write yes, no or
not sure." Trials with drawn scenes settled the form: numbers to choose from
are copied from the question by small models, a plain question is not.
Anything that is not clearly yes, no or not sure counts as not sure, never as
yes, and after "not sure" there is another look at once.

**The program keeps the state.** `after` says what must have happened before:
nobody can be back who has not left. Asked all the same, a model now and then
says yes. So "back" is asked only once "left" was seen, with a picture of who
sat there before, and "left" not again until then. In the
trials a stranger was taken for the one who had left each time that question
stood among others, and never where it was asked alone, so it always is. What
else is waited for goes into one request, which is quicker than one each.

**What is said is said to them.** `say` holds the very words, and they go out
with the yes. A model that calls the tool may write what to say instead, "a
short greeting", and read out that is worse than nothing: it happened in a
trial. So the looker is asked once, before it is needed, whether these are words
or only describe them. For those that describe, words are made at that moment
and judged the same way. If none come, the agent is asked to say them.

**A remark is about what is there.** It is dropped when the scene has changed
while it was written, when all stood still in its pictures and something moves
now, or after six seconds. It does not tell what is waited for: that is told
once. The person has it in the chat. The
agent reads what happened as a `<monitor-event>`: at once for what it wants to
act on (`tell`), else along with whatever it reads next, so that hours of
remarks begin no steps and fill nothing. In voice mode it is spoken too, when
nobody else has the word, and what Meccha said itself is taken out of what is
heard.

**Where the time goes.** With `MECCHA_WATCH_STEPS` naming a file, each look
writes down when it began, when its first word came, when the yes, and when the
person was told. Nothing that was seen stands in it.

**Its place at the server.** A look goes before quiet work and before helpers'
next steps, and while something is watched one place stays free for it. At a
full server a new look ends the one before it, so only one is out there at a
time, and a remark waits for a free place. A look that had to make way is not
asked again: its moment is over.

**Whose camera.** It is off until the person switches it on in the settings
(`camera`), as long as it is new. Then it opens on the person's own typed words in this session, on
their click, or on their yes to a question. Their words are those the program
was given as theirs; what a page, a file or a film says is not among them. A
short question to the model reads whether they ask for it; no answer is no.
Words that came by voice may have come out of a loudspeaker, so they light up
the camera button instead, and its click opens it; in the terminal one written
word does. A question about it is answered on the screen, not aloud. The agent's own idea is
asked about where things are asked at all; in full autonomy, and where nobody
is there, it stays shut. No rule can allow it for good.

**What is seen of whom.** No picture is written to disk; the last seconds are
in memory until the end. Small pictures go to the person's model and nowhere
else, and where that is not on their network, the first line and `state` name
the server. Whom a picture shows is described by what they do, never named.
In the picture of a screen, windows that are the person's own (password
managers, questions of the system) are black, and Meccha's too.

**Its end.** The person's stop (the button, or Esc, also between turns), a plain
"stop watching" before any model reads it, `on: false`, the end of the source
or of the agent. `sign` shows it in the terminal, `watching` and `camera` in
`state` of the [live protocol](../LIVE.md). A spoken "stop" is not heard while
the film can be: voice mode hears nothing as long as this computer plays
something, and says so.
An end is told before anybody can see that nothing is waited for any more, also
the end of what was never to be seen and of what failed on its way; a wish that
comes too late is answered with it. What happens in the last second of a film is
still looked at, and the end waits up to three seconds for it; a look that takes
longer is told after the end.

**The camera itself.** On Windows it is read with the system's own Media
Foundation (`camera_win.rs`), looked for only when a camera is wanted, since
some editions of Windows come without it; on Linux from the system itself
(`camera_linux.rs`), on macOS with AVFoundation (`camera_mac.rs`). macOS asks
the person itself the first time, and ends a process that asks where the
program around it does not say what for: so a process of its own asks. Tests
read a film or a made-up camera, or hand a picture over; none opens a real one.

No picture of the camera is kept. The looker's sheets are made from memory. A
picture the agent sees itself is not in its conversation, since that is written
down in many ways (the session's file, helpers' files, a sum-up, an export):
its block has a mark in place of the pixels, and the words "a camera picture,
12:03, not kept". The pixels are in memory (`provider/unkept.rs`), are put in
for each request to the server the camera was opened for, and are gone when it
is shut; then the words stand there. `a_camera_picture_is_sent_and_never_written`
in `tests/live_cli.rs` looks for them in every file. What was seen, in words, is
part of the conversation like everything said.

The person's own "keep this picture" saves one (`keep`): the picture of when
they said it, in the file they want, once for each time they ask.

A debug build takes the film in `MECCHA_CAMERA_FILM` for the camera.

## A film of a window

`crates/watch/src/record.rs` writes the pictures of any `Views` as an MP4 with
chapters and spoken sentences; `shown::find` gives a window at its full size.
An installed ffmpeg is given one picture after the other.

- **The film's clock.** A standstill is shown for two seconds, then left out;
  all of it if asked. Time in which nothing can be seen is not in the film. The
  last picture stays until a sentence is over. How long each of them was is in
  `Done`, and every second given there is one of the finished film.
- **A sudden end.** The pictures go into `NAME.part.mkv`, each at once: ended by
  force, it can be played up to there. With an encoder's usual settings nothing
  at all could be. Only a proper end makes the MP4 of it and takes the part away.
- **Pace.** 30 pictures a second up to about 1920 by 1200 points, fewer for
  larger ones, 10 at least: a slow computer must not fall behind what happens.
- **The pointer** is drawn into the pictures where the hands say it is, with a
  ring where it presses, since the pictures of a window have none.
- **The computer's sound** (`record/heard.rs`) is kept beside the film as it
  comes, in `NAME.part.heard`, 690 MB for an hour, and only when the film ends is
  each piece put where its pictures are. Two clocks meet there: the soonest a
  sample ever came says when the first was played. That something sounds is
  known a moment late, so after a standstill the sound begins up to half a
  second earlier than the pictures go on, over what was silent.
- **Covering.** `cover` writes a second film with solid boxes at the places and
  times it is told. The first stays, and shows them still. A box that would
  cover nothing is refused: somebody would rely on it.
- **Files.** Nothing is written over, neither a film nor what is left of one.
  No title of a window and no path is in its data.
