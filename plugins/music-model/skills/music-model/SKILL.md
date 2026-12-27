---
name: music-model
description: Makes whole pieces of music on this computer from a description, with or without singing, from ten seconds to ten minutes, and can remake or repair part of a recording. Use for songs with lyrics, background music for a game or film, a jingle, or a loop.
---

# Songs and music by a model, on this computer

ACE-Step 1.5 (MIT; its makers allow commercial use). It runs as a small server that you send requests to.

## Machine

About 10 GB of disk for the models. A graphics card with 4 GB plays music alone, 6 GB or more adds the part that plans the song and writes missing details. On a processor alone it works but is very slow: say so before starting. Python 3.11 or 3.12.

## Install once

```bash
git clone https://github.com/ace-step/ACE-Step-1.5 ~/.local/share/ace-step
cd ~/.local/share/ace-step && git checkout 2e59c9d00d62c86ddb3d3b779203a20663f001f7 && uv sync
```

## Start the server

```bash
cd ~/.local/share/ace-step && uv run acestep-api --port 8001
```

Run it in the background and wait until `curl -s http://127.0.0.1:8001/health` answers; the first start fetches the models. Do not use its `start_api_server.sh`: that one looks for updates and leaves the checked version. Stop the server when the work is done; it holds the card's memory.

## Make a piece

`song.py` lies next to this file. It sends the request, waits, and saves the sound files:

```bash
python3 song.py out/theme '{"prompt": "calm piano and soft strings, slow, hopeful", "lyrics": "[inst]", "audio_duration": 60, "bpm": 80, "audio_format": "wav"}'
```

- `prompt` names style, instruments, mood and voice. Plain musical words work better than a story.
- `lyrics` with `[Verse]`, `[Chorus]`, `[Bridge]` lines for a song, and `vocal_language` ("en", "de", ...). `[inst]` for no singing.
- `"thinking": true` lets the planning part work first: better songs, needs the 6 GB.
- `audio_duration` 10 to 600 seconds, `bpm`, `key_scale` ("A minor"), `batch_size` (2 by default: two versions to choose from).
- To repeat a result: `"use_random_seed": false, "seed": 7`.
- To redo seconds 10 to 20 of a recording: `"task_type": "repaint", "src_audio_path": "/full/path.wav", "repainting_start": 10, "repainting_end": 20`.

## Check it

- `ffprobe` shows the length you asked for; `ffmpeg -i x.wav -af volumedetect -f null -` shows it is neither silent nor clipped (max below 0 dB, mean above about -35 dB).
- For a loop, cut on a beat and join the end to the start once to hear the seam.
- You cannot judge a melody from numbers: give the person both versions and let them choose.

For notes you write yourself, with exact control, a synthesizer plugin fits better than this model.
