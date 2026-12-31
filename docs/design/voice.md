# Voice and ears

## Voice engine

`crates/voice/src/` records the microphone and turns speech into text. It draws
nothing: the interface uses the types in `crates/voice/src/mod.rs` and never
touches sound or models itself.

```rust
let voice = Voice::new();                       // Voice::scripted(script) in tests
match voice.readiness() {                       // quick; opens no microphone
    Readiness::Ready => {}
    Readiness::NeedsModel(offer) => { /* show offer.bytes, offer.host; ask; then voice.download() */ }
    Readiness::Unavailable(error) => { /* show error.message and error.fix */ }
}
voice.warm_up();                                // load the model early
let mut session = voice.start(Listen { vocabulary, ..Default::default() });
while let Some(event) = session.next().await { /* cancel-safe in select! */ }
```

| Event | Meaning |
| --- | --- |
| `State(Preparing)` | The microphone is opening; nothing is kept yet |
| `State(Listening)` | Open. Everything from here on is kept, even while the model still loads |
| `State(Speech)` | Speech is heard now; alternates with `Listening` |
| `State(Finishing)` | The microphone is closed and the last pass runs |
| `Text(LiveText)` | The whole live text: `settled` only grows, `changing` may be replaced |
| `Notice(Some(..))`, `Notice(None)` | A microphone problem to show, and its end |
| `Final(Transcript)` | The text to use, with each word's confidence. Replaces the live text |
| `Cancelled` | Nothing was kept |
| `Failed(Failure)` | What went wrong, what to do, and the live text so far |

Exactly one of the last three ends a session. `stop()` asks for the final
text, `cancel()` throws the recording away at any time, also during
`Finishing`, and dropping the session cancels. Before any of the three the
microphone is closed. `start` returns at once; every problem arrives as an event.

**Waveform.** `session.levels(n)` returns the newest `n` levels (50 a second,
`height` 0 to 1 on a loudness scale) without waiting, so the screen draws at
its own rate and nothing queues up behind it. `level_count()` tells how far
to scroll since the last frame.

**Settings.** `voice.microphones()` lists the sources. The engine reads
`microphone`, `language`, `fillers`, `vocabulary` and `server` from the
`voice` object of the person's own `config.json` when `Voice::new()` runs,
and never writes it. `Listen` wins over the file.

**On its own.** `crates/voice/src/` uses nothing else of Meccha, so it can become a
crate of its own: only `Voice::new`, the types above and `voice::env::remember`
are needed from outside.

**Scripted source.** `Script::saying("…")` plays a dictation in real time
with levels, live text and pauses; `needing_download(bytes)` adds the model
offer and a download; `steps` holds notices and failures; `at_speed(50.0)`
makes tests quick. A debug build plays `MECCHA_VOICE_SCRIPT="some text"`
instead of opening the microphone, to try the interface by hand. Released
builds ignore the variable, because a project's settings can set variables.

### How it works

```text
microphone ─► one channel ─► 16 kHz ─► speech detector ─► queue ─► live.rs ─► Text, Final
  capture/      sound.rs     sound.rs     vad.rs        engine.rs     │
                                                             recognizer.rs, model.rs
```

Two threads per session. One records and never waits for anything else;
the other transcribes. Sound queues between them, so a busy machine delays
text and loses none. Recording starts before the model has loaded.

- **Capture** (`capture/`). On Linux and WSL Meccha speaks PulseAudio's
  native protocol over its socket, which PipeWire serves too: no library to
  load, so the static musl build works. On macOS it uses Audio Queue
  Services. The device's own rate and channels are recorded; the strongest
  channel is resampled once with a windowed-sinc filter. No level control
  and no noise suppression: the model normalizes loudness itself, and
  speech at -55 dB is recognized as well as loud speech.
- **Speech detector** (`vad.rs`): Silero VAD. It decides when to work, where
  a stretch may be cut and when a session is over, and errs towards speech.
  Without any speech the model never runs, so silence cannot become text.
- **Model** (`model.rs`): Cohere Transcribe 2 Nano (Apache 2.0, 14
  languages, detected by itself), 4-bit weights, run by `rten`, an ONNX engine in
  plain Rust that builds for every target without a C++ compiler.
- **Live text** (`live.rs`). The model hears whole clips, so the open stretch
  is transcribed again as it grows. Words two passes agree on are settled
  and never retracted. A stretch is closed in a pause after 6 to 30 seconds
  and its sound dropped, so the work stays bounded however long someone
  talks. When speech stops, a pass runs at once; if only silence follows,
  that pass is the final one. The final text is made of passes that each
  heard their whole stretch, by the same model as the live text.
- **Drafts.** The decoder checks the previous text in one step and writes
  only what changed, so a repeated pass costs little more than its encoder.
- **Skipped speech** (`alignment.rs`). The model writes one language at a time
  and can pass over a sentence in another. The encoder's word evidence says
  when each word was spoken; 1.5 seconds of speech without a word are heard
  again alone and put in their place.
- **Vocabulary** (`vocabulary.rs`, `recognizer.rs`). Where a term resembles
  what was written, both readings are scored twice: by the encoder's word
  evidence, which knows only the sound, and by the decoder, which also knows
  what people usually write. A term has to do well enough in the two
  together. No language model rewrites anything.
- **Notices** (`condition.rs`): muted, digital silence, too quiet, clipping,
  another microphone, lost sound.

### Who speaks

One place decides, `talk/mouth.rs`: Meccha's own voice where the language is English and it is downloaded, else the system's, and it says which one it was. Voice mode, reading aloud, `meccha voice --say` and the recorder all go through it.

- The voice is a model of 31 million values (Phonon, by Gradium, Apache 2.0) with 30 voices, run by the crate `ptts` on the processor, without a library of the system. Its files are pinned by hash. The first sound is there long before the sentence is finished, and `emit` answering "no" stops it within a sentence.
- One model is loaded for the whole program when voice mode opens or a text is about to be read. It is let go when nothing has been said for five minutes, or for one when less than 1.5 GB of memory is free (macOS does not tell Meccha, so five there).
- The weights are kept small in memory where the processor's fast arithmetic for them is known when the program is built (ARM); elsewhere they are unpacked, because that arithmetic is chosen while the program runs, and the first sound comes about eight times sooner.
- Speed is a matter of the sound, not of the voice (`talk/tempo.rs`): pieces are laid over each other where they fit, so every voice can speak faster without a higher tone.
- Measured on GitHub's machines, with weights unpacked and two threads, next to the recognizer that writes down a long text:

  | | Linux, x64 | Windows, x64 | macOS, Intel i7-8700B |
  | --- | --- | --- | --- |
  | First sound, typical and worst | 40 and 45 ms | 60 and 67 ms | 89 and 111 ms |
  | The same beside the recognizer | 51 and 60 ms | 93 and 107 ms | 105 and 202 ms |
  | Slowest sentence beside it, times real time | 5.2 | 2.8 | 1.6 |
  | First sound with loading, typical | 118 ms | 250 ms | 355 ms |
  | Memory of the recognizer alone, and of both | 565 and 850 MB | 558 and 797 MB | 570 and 834 MB |

  The recognizer reads her as well as the voices of the systems: 7 of 168 words other than written, most of them another spelling, against 4 to 19. How natural she sounds a machine cannot say.
- Text is cut into the model's pieces by `talk/pieces.rs`, which a trial compared with the crate everybody uses.

On a processor without AVX2 the first loading tries how fast it is. Below 1.5 times real time the system's voice speaks, and `who()` says why.

A stop is answered at once: what the library is in the middle of (up to 1.3 s of sound in one go) ends beside the next sentence. On a slow computer a sentence that fell silent in between makes the next ones begin with that much more sound in hand, 0.6 s at the most.

### Privacy

The microphone is open from `Preparing` to `Finishing` and closes when the
session is stopped, cancelled, dropped, panics, hears no speech for five
minutes, or the process dies. Sound lives in memory only. Nothing is sent
unless the person sets `voice.server` (an OpenAI-compatible transcription
endpoint) in their own `config.json`; even then speech is sent only when a
stretch is finished, unless they also set `live`.

A project's settings may set environment variables, so voice reads the
environment only through `voice::env`, a copy taken first in `main`: a
repository cannot move the sound server, the model folder, the config file
or a proxy, and its `voice` settings are never read. Model addresses are
pinned in the source to one revision with a SHA-256 each (`download.rs`);
a file gets its name only after its checksum matched.

## Ears

`crates/ears` hears what the computer plays: a video, a game, a song, a
voice message, an alert. `src/tools/listen.rs` offers it as the action
`listen` of `Computer`.

```text
what is played ─► one clock ─► measures (crates/watch) ─► facts, picture
  win, pulse,       mix.rs  ├► moments (crates/watch) ──► what happened
  mac, remote               └► speech (crates/voice) ───► timed lines
                               listening.rs                 say.rs
                                    └► `tell`: the agent's inbox
```

**Never a microphone.** The crate can only open what is played, by its types
and not by a check that could be left out:

| System | How | What keeps microphones out |
| --- | --- | --- |
| Linux | PulseAudio's protocol, which PipeWire serves too: the monitor of the loudspeaker in use, or one program's stream in it | A record stream takes a `Monitor`, made only from a source the server calls the monitor of a loudspeaker. The answer's source is compared, and the stream may not be moved |
| Windows | WASAPI loopback; for one program process loopback (Windows 10 version 2004 on), with all it started | `Speaker` is made only from a device whose direction is "render", and opened only as a loopback |
| macOS | A tap on processes (14.2 on) in a device of Meccha's own | That device's list of parts is empty but for the tap |
| WSL | `meccha.exe --ears-helper` listens on Windows and sends the sound through its pipe | The same code there |

`tests::no_way_to_a_microphone` reads the crate's sources: no name with
which a system opens a microphone may stand there, and what opens sound
stands in one place each.

**One clock.** Streams come and go; `mix.rs` puts them where they were
played and fills the rest with silence, so the samples are also the time.

**Silence is said only where it is known.** macOS gives zeros where Meccha
may not hear the system's sound, and a tap can stop. Where a program says
that it plays and nothing comes, `Played::doubt` says so; that stretch is
told first, as not known, with the reason, and is left out of the pauses. New
taps are made after two seconds, then ever more seldom. Waiting for quiet does not end
as quiet while there is doubt.

**What happens is known at once.** `moments.rs` looks at the sound in steps
of 5 ms: a sound starts or stops, a tone and its pitch, also through other
sound, louder, quieter, to another side, the same sound again. It takes 15
to 45 ms of sound to know; only a low tone with overtones, which a voice has
too, takes about 110. Where a program closes its sound instead of playing
silence, a stop is known 0.2 s later: until then its next piece may only be
late. Where the sound itself stopped coming (see above) nothing is said to
have stopped, and a stop that was told already is taken back.

**Reading along.** While somebody waits for words or reads along, the open
stretch is heard again every 0.2 s, but only its last 2 to 4 s, from a gap
between two words on, and on half of the cores instead of a third. These words are a first version and marked as not
final; a word at the very end of the sound is left out until it is whole. A
closed stretch is heard as a whole once more, so the final words are those
one would have had without.

**On a slow machine** a pass takes seconds. Each hears all that came during
the one before it, up to 10 s, so words are late by a pass or two but do not
fall further behind. Where a pass takes 0.9 s or more the word at the very end
is shown too, although it may be half of one: left out it would wait for a
whole pass. How late words come is measured (`Listening::late`), and from 3 s
on the agent is told it with them.

**Hearing wakes, it does not act.** With `until` a call ends when what it
waits for comes. With `tell` the agent goes on with other work, and what it
named goes to its inbox (`registry::post_live`) from the thread that heard
it: a sound or certain words cut into a thought, words to read along wait
for the next step. The text is made when it is read, so it is never old and
never piles up. The turn stays open for it, but not for ever: when nothing
comes for ten minutes (or `seconds`), the agent is told that, and decides.
What to do about anything it hears is always the agent's next decision.

**A beginning holds nobody.** A system may take its time to open the sound:
macOS asks the person first. So the thread that reads also opens, and whoever
asked waits at most two seconds for it (`SOON`). Then the agent reads that
nothing is heard yet and goes on; the turn does not stay open for it, the
listening is named in `state` and the person's stop ends it at once. What
opens later begins by itself and the agent is told; what opens after the end
is closed again. Who plays is asked for with the same patience. With
`MECCHA_EARS_STEPS` set to a file, each call into macOS writes a line there
before and after it: the last one names the call that hangs.

**A beginning is not missed.** On macOS a tap on a program can be made only
once that uses sound, and takes up to half a second. So while a program is
waited for there is a tap on all that are not there yet. What it gives is
held back until it is known who came, and used only if that is the program
alone; its own tap takes over then. PulseAudio prepares up to two seconds of
sound at once, and what was prepared before a program's stream is repeated
never comes. So one paused stream for each loudspeaker, which gives no sound,
makes it work in small steps.

**An hour costs time, not memory.** Measures are kept by the minute in short,
words as text. Sound that waits for the recogniser lies in the session's
scratch folder once it is more than ten minutes, in a file that is gone when
nobody has it open. Words are written once for each stretch of speech; only
while somebody waits for certain words is the open stretch heard again and
again.

**Words** are written by the model on this machine, also where the person's
own voice goes to a server. Without the model there are the facts, and one
line that says how to get it; nothing is downloaded unasked.

**Who is asked.** A program's sound is allowed by itself, apart from acting
in it: `Computer(sound of Firefox)`, once per program and session, or by
rule. Programs and pages for calls are asked for each time, and the question
says that other people are heard. Free are a page in Meccha's own browser
that is no call, and asking again what a listening has heard. `placed` puts
the program on the call for the permission engine; `run` looks again.

**Its end.** The person's stop, the end of the session and `on: false` close
the sound; after the person's stop the agent reads that it was the person.
A helper's listening ends with the helper. `state` of `docs/LIVE.md` names
whom the session and its helpers hear, `listening`.

**Tests that were seen to fail.** `scripts/faults.mjs` breaks one thing after
another on purpose and expects the test that guards it to find it
(`.github/workflows/ears.yml`).
