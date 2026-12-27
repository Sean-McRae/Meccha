---
name: comfyui
description: Runs picture, video, sound and 3D models on this computer through ComfyUI, driven by commands instead of its window. Use to run a ComfyUI workflow file, to try an open model that has no tool of its own, or to make many versions with changed settings.
---

# ComfyUI from the terminal

ComfyUI (GPL-3.0) is a server that runs a workflow: a JSON file of connected steps. What it makes, and whether it may be sold, depends on the model you load; read that model's licence.

## Machine

Python 3.12 to 3.14. A graphics card with 4 GB and 8 GB of memory runs even large models, slowly; more is faster. `--cpu` works for small ones. Models are 2 to 30 GB each: name the size and ask before you fetch one.

## Install once

```bash
git clone --branch v0.50.0 --depth 1 https://github.com/Comfy-Org/ComfyUI ~/comfy/ComfyUI
cd ~/comfy/ComfyUI && uv venv --python 3.13 .venv
uv pip install --python .venv/bin/python torch torchvision torchaudio --extra-index-url https://download.pytorch.org/whl/cu130
uv pip install --python .venv/bin/python -r requirements.txt
```

Without an NVIDIA card, `docs/installation.md` there has the PyTorch line for yours. If the person already has ComfyUI, use theirs.

## Start it

```bash
cd ~/comfy/ComfyUI && .venv/bin/python main.py --disable-auto-launch --offline
```

In the background, on port 8188, for this computer only. `--offline` keeps its paid online steps off. It is ready when `curl -s http://127.0.0.1:8188/system_stats` answers. Never add `--listen` unless the person asks: anyone who reaches the port can run it.

## The workflow

- The server wants the API form: `{"3": {"class_type": "KSampler", "inputs": {...}}, ...}`. A file with `"nodes": [...]` is the window's form; have it exported with "Export (API)".
- `script_examples/basic_api_example.py` in the folder shows a whole picture workflow to start from.
- What a step accepts: `curl -s http://127.0.0.1:8188/object_info/KSampler`. Which models are there: `/models`, then `/models/checkpoints`. Use only names you see there.
- An input such as `["4", 0]` means the first output of step 4.

Extra steps ("custom nodes") are other people's code that runs with your rights. Install one only after the person agrees, and name where it comes from.

## Run it

`run.py` lies next to this file. It changes inputs, waits, and saves every result:

```bash
python3 run.py workflow.json out/ 6.text="a red fox in snow" 3.seed=7
```

`6.text` is input `text` of step 6. A refused workflow is printed with the step and the reason; usually a model name that is not there.

## Check it

Look at each picture, or at frames of a video taken with ffmpeg. All black or noise: wrong VAE, or settings meant for another model. "Out of memory": a smaller size, or start with `--lowvram`. `curl -s -X POST http://127.0.0.1:8188/free -H 'Content-Type: application/json' -d '{"unload_models": true, "free_memory": true}'` gives the memory back. Stop the server at the end.
