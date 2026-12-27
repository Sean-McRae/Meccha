---
name: block-models
description: Builds blocky low-poly models out of boxes, in the style of Minecraft and voxel games, and saves them for Blockbench and as GLB for any engine. Use for mobs, furniture, tools, vehicles and blocks in that style.
---

# Models made of boxes

Blockbench (GPL-3.0; models you make are yours) is the usual editor for these. It has no way to run without its window, so write the model here and let the person open it there to look or change it: https://web.blockbench.net runs in the browser, nothing to install.

`boxes.py` lies next to this file (Python only). It takes a list of boxes and writes both `OUT.bbmodel` for Blockbench and `OUT.glb` for three.js, Godot, Blender, Unity and others.

```json
{"name": "table", "parts": [
  {"name": "top",  "from": [-8, 14, -8], "to": [8, 16, 8], "colour": "#a0693c"},
  {"name": "leg",  "from": [-7, 0, -7], "to": [-5, 14, -5], "colour": "#7a4a28"},
  {"name": "lid", "from": [-4, 16, -4], "to": [4, 17, 4], "colour": "#d9c7a0", "turn": [0, 45, 0], "about": [0, 16, 0]}]}
```

```bash
python3 boxes.py table.json out/table
```

- 16 units are one block, one metre in the GLB. y is up, the front looks towards -z, the ground is y = 0.
- `turn` is degrees about x, y and z around the point `about`. Give a leg or an arm `about` at its joint.
- Boxes that share a face flicker: let one reach 0.1 into the other.
- Minecraft Java blocks allow -16 to 32 on each axis and a turn about one axis only, by at most 45 degrees.

Pictures on the faces, bones and movement are added in Blockbench, or in Blender after importing the GLB.

## Check it

The script prints the size of the whole. Render the GLB from the front, the side and above and look: parts touch, nothing floats, left and right match, and it is known by its shape alone.
