---
name: game-terrain
description: Makes large landscapes for a Godot 4 game - hills, valleys, islands, painted ground, grass and rocks - with the Terrain3D add-on, from a height picture or from code. Use for open worlds, outdoor levels and real places from map data.
---

# Landscapes in Godot

Terrain3D v1.1.0 (MIT), an add-on for Godot 4 on Windows, Linux and Mac; 46 MB. It is only for Godot: in the browser or Blender, build the ground from a height picture yourself.

```bash
curl -LO https://github.com/TokisanGames/Terrain3D/releases/download/v1.1.0-stable/Terrain3D_v1.1.0-stable.zip
```

Copy `addons/terrain_3d` from it into the project's `addons/`. In `addons/terrain_3d/terrain.gdextension`, `compatibility_minimum` says the oldest Godot that works. Add to `project.godot`:

```ini
[editor_plugins]
enabled=PackedStringArray("res://addons/terrain_3d/plugin.cfg")
```

Then `godot --headless --path P --import`, twice if the first run says the class is unknown.

## Make the ground from code

```gdscript
extends Node3D
func _ready() -> void:
	var terrain := Terrain3D.new()
	add_child(terrain, true)
	terrain.region_size = Terrain3D.SIZE_1024
	terrain.material.auto_shader_enabled = true      # grass on flat ground, rock on slopes
	var noise := FastNoiseLite.new()
	noise.frequency = 0.0005
	var img := Image.create_empty(2048, 2048, false, Image.FORMAT_RF)
	for x in 2048:
		for y in 2048:
			img.set_pixel(x, y, Color(noise.get_noise_2d(x, y), 0, 0))
	terrain.data.import_images([img, null, null], Vector3(-1024, 0, -1024), 0.0, 150.0)   # place, offset, height
	terrain.data.save_directory("res://terrain")     # an empty folder that exists
```

- Heights are metres after the scale (here 150). One pixel is one metre.
- A height picture must be EXR or R16. Eight-bit pictures (all PNG in Godot) give stairs.
- Later scenes only need a Terrain3D node whose `data_directory` is that folder.
- Ground pictures: `terrain.assets.set_texture_asset(0, ...)`. Grass and rocks: `terrain.instancer.add_transforms(...)`. `demo/src/CodeGenerated.gd` in the download shows both whole.
- `terrain.data.get_height(position)` puts things on the ground; it gives NAN outside the landscape, so test for that.

## Shape it like land

One noise looks like a crumpled sheet. Mix one large form (0.0005) with medium (0.003) and small (0.02), each much weaker than the one before; flatten where people walk; cut paths and rivers in on purpose; leave one landmark to steer by.

## Check it

`get_height` at a few points gives sensible numbers, not NAN. Then film the scene with the camera at eye height and from above (`--write-movie`, not `--headless`) and look at stills: no holes, no stairs, nothing floating.
