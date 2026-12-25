---
name: local-voice
description: Turns written words into natural speech on this computer, in English or 22 other languages, and can copy the sound of a voice from a ten-second recording. Use for narration, a talking character, voices in a game or film, or reading a text aloud into a sound file.
---

# Speech from text, on this computer

The model is Chatterbox (MIT). Its makers stopped work on it in August 2026: it still works, but gets no fixes, so keep the exact commit below.

## Which model

| | Languages | Download | Machine |
|---|---|---|---|
| Nano | English | 3 GB | a processor is enough: about 3 times faster than real time on 8 cores |
| Turbo | English | 4 GB | graphics card |
| Multilingual V3 | 23, English among them | several GB | graphics card; a processor works, slowly |

Take Nano unless the person needs another language or the best quality.

## Install once

Python 3.11 in a folder of its own; PyTorch comes with it (several GB). The package on PyPI is older and has no Nano, so take the source:

```bash
uv venv --python 3.11 ~/.local/share/chatterbox
uv pip install --python ~/.local/share/chatterbox/bin/python "chatterbox-tts @ git+https://github.com/resemble-ai/chatterbox@ab55923c27757c90cfcc407baa57dc25a7d25217"
```

The model itself is fetched on first use.

## Speak

```python
# say.py: run with ~/.local/share/chatterbox/bin/python say.py
import torch, torchaudio
from chatterbox.tts_turbo import ChatterboxTurboTTS

device = "cuda" if torch.cuda.is_available() else "cpu"
model = ChatterboxTurboTTS.from_pretrained(device=device, nano=True)   # nano=False is Turbo
lines = ["Welcome back. [chuckle] We kept your seat.", "The storm arrived before noon."]
for i, line in enumerate(lines, 1):
    wav = model.generate(line)          # add audio_prompt_path="voice.wav" to copy a voice
    torchaudio.save(f"line{i:02}.wav", wav, model.sr)
```

- One sentence or two per call. Join the files afterwards with ffmpeg; long texts in one call drift.
- `[laugh]`, `[chuckle]` and `[cough]` are acted out by Nano and Turbo.
- Other languages: `from chatterbox.mtl_tts import ChatterboxMultilingualTTS`, then `ChatterboxMultilingualTTS.from_pretrained(device=device, t3_model="v3")` and `generate(text, language_id="fr")`. Codes: ar da de el en es fi fr he hi it ja ko ms nl no pl pt ru sv sw tr zh.
- The voice recording: about ten seconds of one person, no music, in the language to be spoken.

## Check it

- `ffprobe -v error -show_entries format=duration line01.wav`: roughly 2.5 words a second. Far shorter means words are missing, far longer means it rambled: generate that line again.
- If a speech recogniser is at hand, write the sound back to text and compare it with the script.
- Say where the files are, so the person can listen.

## Say this to the person

Copy a real person's voice only with that person's consent. Every file carries an inaudible mark that says it was made by a model.
