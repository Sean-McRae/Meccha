---
name: godot-without-a-window
description: Works on a Godot 4 project from commands only - installs the engine, imports, checks scripts, runs a scene, takes pictures and film of it, and builds the finished game for Windows, Linux or the web.
---

# Godot from the terminal

Godot 4.8 (MIT), one file of about 70 MB, no installer.

```bash
mkdir -p ~/.local/share/godot && cd ~/.local/share/godot
curl -LO https://github.com/godotengine/godot/releases/download/4.8-stable/Godot_v4.8-stable_linux.x86_64.zip
python3 -m zipfile -e Godot_v4.8-stable_linux.x86_64.zip . && chmod +x Godot_v4.8-stable_linux.x86_64
```

Use the version a project was made with (`config/features` in `project.godot`). Below, `godot` is that file and `P` the project folder.

| To | Command |
|---|---|
| read in new files; always first | `godot --headless --path P --import` |
| find mistakes in a script | `godot --headless --path P --check-only --script res://player.gd` |
| run a script of your own (`extends SceneTree`) | `godot --headless --path P --script res://tools/make.gd` |
| run a scene for 300 frames | `godot --headless --path P res://level.tscn --quit-after 300` |
| film a scene | `godot --path P res://level.tscn --write-movie /tmp/shot.avi --fixed-fps 30 --quit-after 150` |
| build the game | `godot --headless --path P --export-release "Linux" /full/path/game.x86_64` |

- `--headless` draws nothing: pictures need the film line, without `--headless`. With no screen, put `xvfb-run -a` before it and `--rendering-driver opengl3` after `godot`. Take stills from the film with ffmpeg.
- Building needs `export_presets.cfg` in the project and the export templates of the same version (a large extra download: ask first). The name must match a preset's `name`.
- Scenes (`.tscn`), resources (`.tres`) and `project.godot` are text. For anything beyond small changes let a script build the scene and save it with `ResourceSaver`: hand-written ids break easily.

## Check it

Read everything the command printed: Godot often ends with success although `SCRIPT ERROR` or `Failed loading resource` was printed. Then look at stills from the film.
