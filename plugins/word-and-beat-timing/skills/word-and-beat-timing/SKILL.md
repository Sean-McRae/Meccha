---
name: word-and-beat-timing
description: Finds when each word is spoken in a recording and when each beat of a piece of music falls, as exact times in a file. Use for subtitles, captions that light up word by word, moving lips to speech, writing down what was said, or cutting pictures to music.
---

# When each word and each beat falls

Two separate tools. Install only the one the work needs, each in a folder of its own.

## Words: WhisperX 3.8.6 (BSD-2)

Writes down speech and times every word. Python 3.10 to 3.13, ffmpeg. Several GB with PyTorch; the listening model comes on first use (small 0.5 GB, large-v3 3 GB).

```bash
uv tool install --python 3.12 whisperx==3.8.6
whisperx talk.wav --model small --language en --device cpu --compute_type int8 --output_format json --output_dir timing
```

With an NVIDIA card: `--model large-v3 --device cuda --compute_type float16 --batch_size 4`. Leave `--language` out if you do not know it. `--output_format srt` gives subtitles; add `--max_line_width 42 --max_line_count 2`.

`timing/talk.json` holds `segments[].words[]`, each with `word`, `start`, `end` in seconds.

- Words such as "2014." or "£13.60" get no `start` or `end`: spell numbers out, or fill the gap from the neighbours.
- If the exact script is known, keep the script's spelling and take only the times.
- Telling speakers apart (`--diarize`) needs the person's own Hugging Face account and an accepted agreement. Do it only if they ask.

## Beats: librosa 1.1.0 (ISC)

Runs on any processor. Needs Python 3.13 or newer.

```bash
uv run --python 3.13 --with librosa==1.1.0 beats.py song.wav
```

```python
# beats.py
import json, sys, librosa, numpy as np
y, sr = librosa.load(sys.argv[1], sr=None)
tempo, beats = librosa.beat.beat_track(y=y, sr=sr, units="time")
hits = librosa.onset.onset_detect(y=y, sr=sr, units="time")
json.dump({"bpm": round(float(np.atleast_1d(tempo)[0]), 2), "beats": [round(float(t), 3) for t in beats],
           "hits": [round(float(t), 3) for t in hits]}, open("beats.json", "w"))
```

`beats` is the steady pulse, `hits` every struck note. The tempo is sometimes found at half or double speed: if the spacing feels wrong, pass `start_bpm=` near the true one. Music without a pulse has no beats to find; use `hits`.

## Check it

- Times rise, none lies past the end of the file (`ffprobe`), and nearly every word has one.
- Read the text against the script or what the person says was spoken.
- For beats, mix a click at each time (`librosa.clicks(times=beats, sr=sr, length=len(y))`) and give the person that file to hear.
