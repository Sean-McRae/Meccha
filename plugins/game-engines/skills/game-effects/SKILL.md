---
name: game-effects
description: Makes explosions, fire, smoke, sparks, magic and hits for games - built into the engine, or as Effekseer effect files that play in many engines - and turns Effekseer files into the form a game loads.
---

# Effects

Build an effect in the engine itself when the game uses only one: `GPUParticles3D` in Godot, particles in Phaser, `ParticleSystem` in Babylon.js. Choose Effekseer (MIT) when the project already has its files (`.efkefc`, `.efkproj`), or the same effect must play in several engines: it has players for Unity, Unreal, Godot, the browser and C++.

## Effekseer 1.80.8 from the terminal

Linux, Windows and Mac, about 100 MB: `https://github.com/effekseer/Effekseer/releases/tag/1808`. Unpack it into a folder of its own. On Linux run `chmod +x Tool/Effekseer Tool/bin/Effekseer` once.

```bash
Tool/Effekseer -cui -in fire.efkefc -e fire.efk              # what a game loads
Tool/Effekseer -cui -in fire.efkefc -e fire.efk -m 0.5       # at half size
Tool/Effekseer -cui -in old.efkproj -o new.efkefc            # to the newer form
```

- `-cui` keeps the window shut. Use full paths.
- It cannot draw a preview from the terminal, and designing an effect from nothing is done in its window. What works without it: take a file from its `Sample` folder that is close, change it, and export. Check the licence note next to a sample before shipping it.
- An `.efk` needs its pictures and models beside it, at the same relative paths.

## Check it

The program prints an error and may still end normally, so see that the new file exists and is not empty. Then play the effect in the game and take pictures at the start, the middle and the end: it is visible, it ends, and nothing stays behind. An effect that shows nothing usually lacks its pictures.

## What makes it look right

Something fast at the start (a flash of two or three frames), something that lingers (smoke), and something small that flies out (sparks). Fade and shrink; never let particles vanish at once. Keep big see-through squares few: they, not the number of particles, make a game slow.
