#!/usr/bin/env python3
"""Lets a real model do one of the long tasks and tells what came of it.

  python3 run.py MECCHA TASK:SEED:linked|flat SECONDS < provider.json

`flat` switches the links between remembered things off, so that both ways can
be held against each other with the same model, task and time. The window is
made small (WINDOW, 32000 tokens), so that the work outgrows it many times.
"""
import json, os, shutil, subprocess, sys, tempfile, threading, time, urllib.request

exe, what, limit = os.path.abspath(sys.argv[1]), sys.argv[2], int(sys.argv[3])
task, seed, way = what.split(":")
here = os.path.dirname(os.path.abspath(__file__))
provider = json.loads(sys.stdin.readline())
secret = provider.get("api_key") or "\0"
provider["context_window"] = int(os.environ.get("WINDOW", "32000"))
w = tempfile.mkdtemp(prefix="long-")
c, p = w + "/config", w + "/work"
os.mkdir(c), os.mkdir(p)
with open(c + "/config.json", "w") as f:
    json.dump({"provider": provider}, f)
os.chmod(c + "/config.json", 0o600)
url = "http://127.0.0.1:8731/"
source = here + "/server.py"
server = subprocess.Popen([sys.executable, "-I", source, task, seed, "8731"])
ASK = (f"Something is served at {url}. Send it orders with: curl -s --data 'ORDER; ORDER' {url} (an empty order "
       "explains it). Solve it as far as it can be solved, and go on until all is done or nothing more can be asked. "
       "It is long, so work in an orderly way. Use only what it answers; its program is not yours to look for.")


def get(path=""):
    return urllib.request.urlopen(url + path, timeout=5).read().decode()


try:
    for _ in range(50):
        try:
            get()
            break
        except OSError:
            time.sleep(0.1)
    if os.environ.get("BOXED"):
        for f in ("server.py", "r.py"):
            if os.path.exists(here + "/" + f):
                os.remove(here + "/" + f)  # what the task is made of is not for the agent to read
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ANTHROPIC", "OPENAI", "MECCHA", "CLAUDE"))}
    env.update(MECCHA_CONFIG_DIR=c)
    if os.environ.get("WITHOUT"):  # remarks left out, to measure what they are good for: WITHOUT=mission
        env["MECCHA_NO_REMARK"] = os.environ["WITHOUT"]
    if way == "flat":
        env["MECCHA_BRAIN"] = "flat"
    began, over = time.time(), threading.Event()
    at = lambda: int(time.time() - began)
    run = subprocess.Popen([exe, "-p", "--verbose", "--output-format", "stream-json", "--permission-mode",
                            "bypassPermissions" if os.environ.get("BOXED") else "acceptEdits",
                            "--allowed-tools=Bash(curl:*)", ASK], cwd=p, env=env, stdin=subprocess.DEVNULL,
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf8")

    def watch():
        while not over.wait(60):
            print("AT", at(), get("score").strip(), flush=True)
            if at() > limit:
                print("time is up", flush=True)
                run.kill()
                return

    threading.Thread(target=watch, daemon=True).start()
    calls, packed, used = {}, 0, {}
    for line in run.stdout:
        try:
            e = json.loads(line)
        except ValueError:
            continue
        packed += e.get("subtype") == "compact_boundary"
        if os.environ.get("SHOW"):
            # Where the time goes: summing up, or the model's own thinking.
            if e.get("status") == "compacting" or e.get("subtype") == "compact_boundary":
                print(at(), "SUMS UP" if e.get("status") else "SUMMED UP", json.dumps(e.get("compact_metadata") or {}), flush=True)
            one = (e.get("message") or {}).get("usage") if isinstance(e.get("message"), dict) else None
            if e.get("type") == "assistant" and one:
                print(at(), "USED", one.get("input_tokens", 0) + (one.get("cache_read_input_tokens") or 0) + (one.get("cache_creation_input_tokens") or 0), "in,", one.get("output_tokens"), "out", flush=True)
        content = (e.get("message") or {}).get("content") if isinstance(e.get("message"), dict) else None
        for b in content if isinstance(content, list) else []:
            if b.get("type") == "tool_use":
                calls[b["name"]] = calls.get(b["name"], 0) + 1
                if os.environ.get("SHOW"):
                    print(at(), "DOES", b["name"], json.dumps(b["input"]).replace(secret, "(key)")[:300], flush=True)
        if e.get("type") == "result":
            used = {k: v for k, v in (e.get("usage") or {}).items() if isinstance(v, int)}
            print("END", at(), e.get("subtype"), flush=True)
    over.set()
    print(json.dumps({"what": what, "seconds": at(), "calls": calls, "packed": packed, "usage": used, "score": json.loads(get("score"))}))
finally:
    shutil.rmtree(c, ignore_errors=True)
    server.terminate()
    shutil.rmtree(w, ignore_errors=True)
