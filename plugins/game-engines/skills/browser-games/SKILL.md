---
name: browser-games
description: Starts a 2D or 3D game or interactive scene for the browser with three.js, Babylon.js or Phaser, at versions that fit together, and checks that it really runs. Use when choosing an engine for a browser game, setting one up, or when code written for an older version of these engines breaks.
---

# Games in the browser

## Which one

| | For | Version | Licence |
|---|---|---|---|
| Phaser | 2D: platformers, puzzles, top-down, mobile | `phaser@4.3.0` | MIT |
| three.js | 3D where you decide the look and add the game parts yourself | `three@0.188.0` | MIT |
| Babylon.js | 3D with physics, sound, menus, animation and an inspector built in | `@babylonjs/core@9.40.0` | Apache-2.0 |

Keep the engine a project already uses. Pin the exact version: these change between minor versions.

## Set up

```bash
npm create vite@latest game -- --template vanilla-ts && cd game && npm install && npm install --save-exact three@0.188.0
```

One page without a build step works too: an import map to `https://cdn.jsdelivr.net/npm/three@0.188.0/build/three.module.js`, served with `python3 -m http.server`. A page opened as a file cannot load modules.

## What older code gets wrong

- **Phaser 4** is not Phaser 3: pipelines, tint, effects, masks and shaders changed, and `Point`, `Mesh` and others are gone. After `npm install` read `node_modules/phaser/skills/phaser4-core/SKILL.md`, and the one there for what you are building.
- **three.js**: add-ons come from `three/addons/...`; `Timer` replaces `Clock`. Look a class up at https://threejs.org/docs/llms.txt instead of trusting memory.
- **Babylon.js**: with `@babylonjs/core` some features work only after an import for their effect, such as `import "@babylonjs/core/Physics/v2/physicsEngineComponent"`. A "... needs to be imported" error names it.

## Check it

1. `npx vite build` ends without errors.
2. Open the page in a real browser, read the console, and take a picture. No red lines, and the picture shows the game rather than one flat colour.
3. Play it: press the keys, wait, take a second picture, and compare. Things that should move have moved; losing and starting again works.
4. Rules without a screen run in Node: `new NullEngine()` for Babylon.js, `type: Phaser.HEADLESS` for Phaser. For three.js keep the rules in files that never touch the renderer.
