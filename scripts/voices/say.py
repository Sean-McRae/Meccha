"""Lets one voice say the sentences of texts.json and takes the time.

    python say.py ENGINE FOLDER

Writes FOLDER/<language>-<n>.wav and FOLDER/times.json: how long loading took,
how much memory it needed, and for each sentence the time to its first sound
and to its last, warm, the middle one of three.
"""
import json
import pathlib
import statistics
import sys
import time
import wave

import numpy as np
import psutil

OURS = ["en", "de", "fr", "it", "es", "pt", "el", "nl", "pl", "vi", "zh", "ar", "ja", "ko"]


def pokka(variant, languages):
    from pokka import PokkaTTS

    tts = PokkaTTS.from_pretrained("bgub/pokka", variant=variant, backend="cpu", revision="1d01f1defb43f71f35869675f0dd00be3a366ed1")
    return tts.SAMPLE_RATE, languages, lambda text, language: tts.stream(text, language)


def phonon():
    import ptts

    ptts.set_num_threads(4)
    tts = ptts.TTS(lang="en", quant="q8")

    def say(text, _):
        with tts.stream(text) as sound:
            yield from sound

    return tts.sample_rate, ["en"], say


def supertonic(steps):
    from supertonic import TTS

    tts = TTS(auto_download=True)
    style = tts.get_voice_style(voice_name="F1")

    def say(text, language):
        sound, _ = tts.synthesize(text=text, voice_style=style, total_steps=steps, lang=language)
        yield np.asarray(sound).reshape(-1)

    return getattr(tts, "sample_rate", 44100), [one for one in OURS if one != "zh"], say


def kokoro():
    from kokoro_onnx import Kokoro

    tts = Kokoro("kokoro-v1.0.int8.onnx", "voices-v1.0.bin")

    def say(text, _):
        yield tts.create(text, voice="af_heart", speed=1.0, lang="en-us")[0]

    return 24000, ["en"], say


def pocket():
    from pocket_tts import TTSModel

    tts = TTSModel.load_model()
    voice = tts.get_state_for_audio_prompt("alba")
    return tts.sample_rate, ["en"], lambda text, _: (part.numpy() for part in tts.generate_audio_stream(voice, text))


MINI = ["en", "de", "fr", "it", "es", "pt", "zh", "ar", "ja", "ko"]
ENGINES = {
    "pokka": lambda: pokka("pokka", [one for one in OURS if one != "el"]),
    "pokka-mini": lambda: pokka("mini", MINI),
    "phonon": phonon,
    "supertonic-2": lambda: supertonic(2),
    "supertonic-5": lambda: supertonic(5),
    "kokoro": kokoro,
    "pocket": pocket,
}


def once(say, text, language):
    began = time.perf_counter()
    first, parts = None, []
    for part in say(text, language):
        part = np.asarray(part, dtype=np.float32).reshape(-1)
        if first is None and len(part):
            first = time.perf_counter() - began
        parts.append(part)
    return first, time.perf_counter() - began, np.concatenate(parts)


def main():
    engine, folder = sys.argv[1], pathlib.Path(sys.argv[2])
    folder.mkdir(parents=True, exist_ok=True)
    texts = json.loads((pathlib.Path(__file__).parent / "texts.json").read_text(encoding="utf-8"))
    ENGINES[engine]()  # fetches what is missing, so that the second one is only loading
    began = time.perf_counter()
    rate, languages, say = ENGINES[engine]()
    loading = time.perf_counter() - began
    began = time.perf_counter()
    cold = once(say, texts["en"][0], "en")[0]
    out = {"engine": engine, "loading": loading, "cold": cold, "sentences": {}}
    for language in languages:
        for n, text in enumerate(texts[language]):
            runs = [once(say, text, language) for _ in range(3)]
            sound = runs[-1][2]
            with wave.open(str(folder / f"{language}-{n}.wav"), "wb") as file:
                file.setnchannels(1)
                file.setsampwidth(2)
                file.setframerate(rate)
                file.writeframes((np.clip(sound, -1, 1) * 32767).astype("<i2").tobytes())
            out["sentences"][f"{language}-{n}"] = {
                "first": statistics.median(r[0] for r in runs),
                "speed": statistics.median(len(r[2]) / rate / r[1] for r in runs),
                "seconds": len(sound) / rate,
            }
    used = psutil.Process().memory_info()
    out["memory"] = getattr(used, "peak_wset", used.rss)
    (folder / "times.json").write_text(json.dumps(out, indent=1))


main()
