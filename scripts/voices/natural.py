"""A mark for how natural each sentence sounds (UTMOS22, 1 to 5), by a model
that belongs to none of the voices.

    python natural.py FOLDER...
"""
import json
import pathlib
import sys

import soundfile
import torch

judge = torch.hub.load("tarepan/SpeechMOS:v1.2.0", "utmos22_strong", trust_repo=True)
for folder in map(pathlib.Path, sys.argv[1:]):
    marks = {}
    for file in sorted(folder.glob("*.wav")):
        sound, rate = soundfile.read(file, dtype="float32")
        with torch.no_grad():
            marks[file.stem] = float(judge(torch.from_numpy(sound).unsqueeze(0), rate))
    if marks:
        (folder / "natural.json").write_text(json.dumps(marks))
