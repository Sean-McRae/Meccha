#!/usr/bin/env python3
"""run.py WORKFLOW OUT [STEP.INPUT=VALUE ...]: runs an API-form workflow on ComfyUI and saves what it made.
The server is http://127.0.0.1:8188, or the one in COMFY_SERVER."""
import json, os, sys, time, urllib.error, urllib.parse, urllib.request

server = os.environ.get("COMFY_SERVER", "http://127.0.0.1:8188")
flow, out = json.load(open(sys.argv[1], encoding="utf-8")), sys.argv[2]
if "nodes" in flow:
    sys.exit("This is the window's form of the workflow. Export it with 'Export (API)' first.")
for change in sys.argv[3:]:
    place, _, value = change.partition("=")
    step, _, name = place.partition(".")
    if name not in flow.get(step, {}).get("inputs", {}):
        sys.exit(f"step {step} has no input '{name}': {sorted(flow.get(step, {}).get('inputs', {}))}")
    old = flow[step]["inputs"][name]
    flow[step]["inputs"][name] = value if isinstance(old, str) else json.loads(value)

request = urllib.request.Request(server + "/prompt", json.dumps({"prompt": flow}).encode(), {"Content-Type": "application/json"})
try:
    job = json.load(urllib.request.urlopen(request))["prompt_id"]
except urllib.error.HTTPError as refused:
    said = json.loads(refused.read())
    for step, why in said.get("node_errors", {}).items():
        for e in why["errors"]:
            print(f"step {step} ({why['class_type']}): {e['message']}: {e['details']}")
    sys.exit(f"refused: {said['error'].get('message', said['error'])}")
started = time.time()
while not (done := json.load(urllib.request.urlopen(f"{server}/history/{job}")).get(job)):
    print(f"working, {time.time() - started:.0f} s", flush=True)
    time.sleep(3)
if done.get("status", {}).get("status_str") == "error":
    sys.exit(f"it failed: {[m[1].get('exception_message') for m in done['status']['messages'] if m[0] == 'execution_error']}")
os.makedirs(out, exist_ok=True)
for step, made in done["outputs"].items():
    for file in (f for kind in made.values() if isinstance(kind, list) for f in kind if isinstance(f, dict) and "filename" in f):
        where = os.path.join(out, os.path.basename(file["filename"]))
        ask = urllib.parse.urlencode({k: file.get(k, "") for k in ("filename", "subfolder", "type")})
        with urllib.request.urlopen(f"{server}/view?{ask}") as got, open(where, "wb") as save:
            save.write(got.read())
        print(where)
