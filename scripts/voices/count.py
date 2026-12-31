"""Counts what our own ears heard of each voice and prints the table.

    python count.py FOLDER...

Each folder holds times.json of say.py, heard.tsv of the example `hear`, and
perhaps natural.json. Errors are words, in Chinese, Japanese and Korean signs.
"""
import json
import pathlib
import statistics
import sys
import unicodedata

SIGNS = {"zh", "ja", "ko"}


def units(text, language):
    text = unicodedata.normalize("NFKC", text).lower()
    text = "".join(c for c in text if not unicodedata.combining(c) or language not in ("ar",))
    kept = "".join(c if unicodedata.category(c)[0] in "LMN" else ("" if c in "'’" else " ") for c in text)
    return list(kept.replace(" ", "")) if language in SIGNS else kept.split()


def errors(said, heard):
    row = list(range(len(heard) + 1))
    for n, one in enumerate(said, 1):
        before, row[0] = row[0], n
        for m, other in enumerate(heard, 1):
            before, row[m] = row[m], min(before + (one != other), row[m] + 1, row[m - 1] + 1)
    return row[-1]


texts = json.loads((pathlib.Path(__file__).parent / "texts.json").read_text(encoding="utf-8"))
print("| voice | loading s | first sound cold ms | first sound ms, typical / worst | times real time | memory MB | natural | errors % by language |")
print("|---|---|---|---|---|---|---|---|")
detail = []
for folder in map(pathlib.Path, sys.argv[1:]):
    if not (folder / "times.json").exists():
        print(f"| {folder.name} | did not speak | | | | | | |")
        continue
    times = json.loads((folder / "times.json").read_text())
    heard = dict(line.split("\t", 1) for line in (folder / "heard.tsv").read_text(encoding="utf-8").splitlines() if "\t" in line)
    wrong = {}
    for name in times["sentences"]:
        language, n = name.split("-")
        said, got = texts[language][int(n)], heard.get(f"{name}.wav", "")
        a, b = units(said, language), units(got, language)
        e = errors(a, b)
        total = wrong.setdefault(language, [0, 0])
        total[0] += e
        total[1] += len(a)
        if e:
            detail.append(f"{folder.name} {name}: {e} of {len(a)}\n  said  {said}\n  heard {got}")
    natural = folder / "natural.json"
    marks = json.loads(natural.read_text()) if natural.exists() else {}
    mark = f"{statistics.mean(marks.values()):.2f}, en {statistics.mean(v for k, v in marks.items() if k.startswith('en')):.2f}" if marks else ""
    first = [s["first"] * 1000 for s in times["sentences"].values()]
    speed = statistics.median(s["speed"] for s in times["sentences"].values())
    each = ", ".join(f"{k} {100 * e / of:.0f}" for k, (e, of) in wrong.items())
    print(f"| {folder.name} | {times['loading']:.1f} | {times['cold'] * 1000:.0f} | {statistics.median(first):.0f} / {max(first):.0f} | {speed:.1f} | {times['memory'] / 1e6:.0f} | {mark} | {each} |")
print("\n<details><summary>What was heard wrong</summary>\n\n```")
print("\n".join(detail))
print("```\n</details>")
