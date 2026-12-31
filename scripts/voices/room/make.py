"""The sounds of the scripted room: python make.py person|own|film FOLDER"""
import json
import pathlib
import sys
import wave

import numpy as np

what, folder = sys.argv[1], pathlib.Path(sys.argv[2])
folder.mkdir(parents=True, exist_ok=True)
texts = json.loads((pathlib.Path(__file__).parent / "texts.json").read_text(encoding="utf-8"))[what]


def write(name, rate, sound):
    sound = np.asarray(sound, dtype=np.float32).reshape(-1)
    sound = sound / max(1e-6, float(np.abs(sound).max())) * 0.8
    with wave.open(str(folder / f"{name}.wav"), "wb") as file:
        file.setnchannels(1)
        file.setsampwidth(2)
        file.setframerate(rate)
        file.writeframes((sound * 32767).astype("<i2").tobytes())


def joined(rate, parts, gap):
    out = []
    for part in parts:
        out += [np.asarray(part, dtype=np.float32).reshape(-1), np.zeros(int(rate * gap), dtype=np.float32)]
    return np.concatenate(out)


if what == "person":
    from pokka import PokkaTTS

    tts = PokkaTTS.from_pretrained("bgub/pokka", variant="mini", backend="cpu", revision="1d01f1defb43f71f35869675f0dd00be3a366ed1")
    for n, text in enumerate(texts):
        write(f"person-{n}", tts.SAMPLE_RATE, np.concatenate([np.asarray(p, dtype=np.float32).reshape(-1) for p in tts.stream(text, "en")]))
elif what == "own":
    import ptts

    tts = ptts.TTS(lang="en", quant="q8")
    said = []
    for text in texts:
        with tts.stream(text) as sound:
            said.append(np.concatenate([np.asarray(p, dtype=np.float32) for p in sound]))
    write("own", tts.sample_rate, joined(tts.sample_rate, said, 0.25))
else:
    from kokoro_onnx import Kokoro

    tts = Kokoro("kokoro-v1.0.int8.onnx", "voices-v1.0.bin")
    voices = ["am_michael", "bf_emma"]
    said = [tts.create(text, voice=voices[n % 2], speed=1.0, lang="en-us")[0] for n, text in enumerate(texts)]
    speech = joined(24000, said, 0.8)
    # Made-up music under it: slow chords with a beat.
    t = np.arange(len(speech)) / 24000
    music = np.zeros_like(speech)
    chords = [(220, 277, 330), (196, 247, 294), (175, 220, 262), (165, 208, 247)]
    for n, chord in enumerate(chords * 40):
        part = (t >= n * 2) & (t < n * 2 + 2)
        for hz in chord:
            for over in (1, 2, 3):
                music[part] += np.sin(2 * np.pi * hz * over * t[part]) / over * 0.05
    beat = np.random.default_rng(1).normal(0, 0.12, len(speech)) * np.exp(-((t * 2) % 1) * 18)
    write("film", 24000, speech / np.abs(speech).max() * 0.6 + music + beat)
