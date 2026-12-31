# Testing

```sh
cargo test                                  # everything
cargo test --lib permissions::              # one area
cargo test --test browser browser_input::   # one browser suite
cargo clippy --all-targets
```

- **No accounts or network needed.** Model calls go to a scripted server inside the tests, and pages come from local fixtures.
- **Browser tests** drive a real headless Chrome or Chromium and are skipped when none is installed. They never touch your own browser profile.
- **Sandbox tests** need bubblewrap on Linux and are skipped without it.
- **Interactive work** is also checked by hand in a real terminal, at several widths, before a release.

Tests must not depend on the speed of the machine: wait for the event itself, and use a time limit only to catch a hang.

## Voice without a microphone

`serve_a_clip` is a stand-in sound server that plays a recording as if it were
spoken. No test opens a real microphone.

```bash
ffmpeg -i clip.wav -ar 48000 -ac 1 -f f32le /tmp/clip.f32
MECCHA_TEST_CLIP=/tmp/clip.f32 MECCHA_TEST_CLIP_ADDRESS=/tmp/address \
  cargo test -p meccha-voice serve_a_clip -- --ignored &
PULSE_SERVER=$(cat /tmp/address) meccha     # then /voice
```

## Long work

`scripts/long/server.py` serves two made-up tasks in which every finding rests on earlier ones: a land with eight keepers, gates and people of whom some lie (`world`), and fourteen unknown rules for numbers, later ones made of earlier ones (`numbers`). Both come from a seed, count what was done and what was asked twice, and are proven to be solvable by `python3 scripts/long/server.py check`.

`scripts/long/run.py` lets a real model do one of them in a small window, so that the work outgrows it many times, and prints how far it came each minute, the calls and the tokens. With `linked` or `flat` as the last part of the task, the same work is done with and without the links between remembered things:

```bash
python3 scripts/long/run.py ./target/release/meccha world:1:linked 1800 < provider.json
```
