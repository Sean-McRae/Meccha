---
name: pixel-art
description: Draws pixel art and turns it into sprites, animations and sprite sheets for a game, and exports Pixelorama projects without opening the program. Use for small game characters, tiles, icons and retro animation.
---

# Pixel art

`pixels.py` lies next to this file (Python only, nothing to install). It turns a text drawing into pictures: one letter is one pixel.

```json
{"colours": {"k": "#1a1c2c", "r": "#b13e53", "s": "#ef7d57"},
 "frames": [["..kk..", ".krrk.", "ksrrsk", ".krrk."], ["......", "..kk..", ".krrk.", "ksrrsk"]],
 "ms": 120}
```

```bash
python3 pixels.py hero.json out/hero
```

It writes `out/hero.png` (all frames side by side, real size, clear background), `out/hero.json` (where each frame lies and how long it stays) and `out/hero-big.png` (eight times larger, for looking). `.` is clear.

## Draw well

- Decide the size first (16, 24, 32) and keep it for everything in the game.
- 4 to 8 colours a thing, from one list for the whole game. Shadows shift towards blue or purple, light towards yellow; do not only darken.
- Get the outline right first: filled with one colour, the thing must still be known.
- Animate by moving whole parts one or two pixels. Walking: 4 to 6 frames, 100 to 150 ms.
- In the game switch smoothing off (nearest neighbour) and scale only by whole numbers.

## Pixelorama 1.2.5 (MIT)

A free editor the person may like to draw in; about 35 MB from `https://github.com/Orama-Interactive/Pixelorama/releases/tag/v1.2.5`. It opens the PNG. From its own `.pxo` files it exports without a window; its settings come after `--`:

```bash
Pixelorama.x86_64 --headless --quit -- hero.pxo --export --spritesheet --output out/hero.png --json
```

`--scale 4` enlarges, `--tag walk` takes one animation, `--split-layers` writes each layer. Layer effects may be missing when exported without a window: compare with the program if the project uses them.

## Check it

Look at the big picture, every frame. No stray pixels, the feet stand on the same row in every frame, and the thing is known at its real size.
