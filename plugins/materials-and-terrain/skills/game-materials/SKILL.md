---
name: game-materials
description: Makes seamless surfaces for 3D models - brick, wood, rock, rust, fabric, tiles - as colour, roughness and normal pictures, with Material Maker, from a recipe that can be changed and made again at any size.
---

# Surfaces from a recipe

Material Maker 1.8 (MIT) makes repeating surfaces out of connected steps, saved as a `.ptex` file, which is JSON. About 100 MB: `https://github.com/RodZill4/material-maker/releases/tag/1.8` (Linux and Windows).

## What it needs

It draws with the graphics card, also from the terminal, so a real or virtual screen must be there and Vulkan must work (`vulkaninfo --summary`). On a machine without a screen try `xvfb-run -a` in front. If neither works, say so and make the surface with your engine's or Blender's own noise and pattern steps instead.

## From the terminal

```bash
./material_maker.x86_64 --export-material --target "Blender" -o /full/path/out --size 2048 /full/path/brick.ptex
```

- Targets: Blender, Godot, Unity, Unreal. It prints which one it took. `*.ptex` does a whole folder.
- Use full paths, and a size that is a power of two.

## Making the recipe

Do not write one from nothing. Start from an example close to what is wanted (`material_maker/examples` in the source at tag 1.8: bricks, dry_earth, floor1, marble, medieval_wall, metal_pattern, paper, rock, rusted_metal, stone_wall and more), then:

- change `parameters` of the steps in `nodes`: `gradient` points of a `colorize` step are the colours (0 to 1), `scale_x` and `scale_y` of a `perlin` step, `rows` and `columns` of a `bricks` step how many repeats, `amount` of a `blend` how strong;
- `connections` say which step feeds which. The step of type `material` is the end: input 0 is colour, 1 metal, 2 roughness, 4 normal;
- change one thing, export at 512, look, repeat. Export large only at the end.

Recipes from the program's website (`website:NUMBER`) are other people's: check the licence there first.

## Check it

- The files exist and none is one flat colour.
- Put the picture beside itself, two by two, and look for the seam and for one spot that catches the eye again and again.
- Use it on the real object in the real light. Dry stone or wood has roughness near 0.7 to 0.9; painted or wet surfaces less.
- Colour pictures are sRGB; roughness, metal and normal are plain data. Bumps that look like dents mean the green part of the normal picture is turned around.
