#!/usr/bin/env python3
"""song.py OUT JSON [SERVER]: asks a running ACE-Step server for music and saves OUT-1.wav, OUT-2.wav, ..."""
import json, os, sys, time, urllib.request

out, ask = sys.argv[1], json.loads(sys.argv[2])
server = sys.argv[3] if len(sys.argv) > 3 else "http://127.0.0.1:8001"


def post(path, body):
    request = urllib.request.Request(server + path, json.dumps(body).encode(), {"Content-Type": "application/json"})
    answer = json.load(urllib.request.urlopen(request, timeout=120))
    if answer.get("error"):
        sys.exit(f"the server refused: {answer['error']}")
    return answer["data"]


task, started = post("/release_task", ask)["task_id"], time.time()
while True:
    state = post("/query_result", {"task_id_list": [task]})[0]
    if state["status"]:
        break
    print(f"working, {time.time() - started:.0f} s", flush=True)
    time.sleep(5)
pieces = json.loads(state["result"] or "[]")
if state["status"] != 1 or not pieces:
    sys.exit(f"it failed: {state['result']}")
os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
for n, piece in enumerate(pieces, 1):
    name = f"{out}-{n}.{ask.get('audio_format', 'mp3')}"
    with urllib.request.urlopen(server + piece["file"], timeout=120) as sound, open(name, "wb") as file:
        file.write(sound.read())
    print(name, piece.get("metas"), "seed", piece.get("seed_value"))
