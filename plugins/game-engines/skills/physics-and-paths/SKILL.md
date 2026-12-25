---
name: physics-and-paths
description: Adds things that fall, collide, roll and stack, vehicles and ragdolls, and characters that find their own way around walls, to a browser or native game. Use for physics, collisions, enemies that chase the player, or crowds.
---

# Physics, and finding the way

First see what the engine has. Godot, Unity and Unreal bring both; Godot can also use Jolt (Project Settings, Physics, 3D). Phaser brings Arcade and Matter for 2D. The libraries below are for three.js, Babylon.js, or an engine of your own.

| | For | Install | Licence |
|---|---|---|---|
| Rapier | the usual choice, 2D and 3D, gives the same result every time | `@dimforge/rapier3d-compat@0.21.0`, `@dimforge/rapier2d-compat@0.21.0`; in Rust `rapier3d` | Apache-2.0 |
| Jolt | many bodies, vehicles, ragdolls, soft bodies | `jolt-physics@1.1.2`; in C++ JoltPhysics v5.7.0 | MIT |
| Recast | walkable ground, paths, crowds | `recast-navigation@0.44.0`; in C++ recastnavigation | MIT (C++: zlib) |

## Rapier

```js
import RAPIER from '@dimforge/rapier3d-compat';
await RAPIER.init();                                  // before anything else
const world = new RAPIER.World({ x: 0, y: -9.81, z: 0 });
world.createCollider(RAPIER.ColliderDesc.cuboid(10, 0.1, 10));     // half sizes, not full
const ball = world.createRigidBody(RAPIER.RigidBodyDesc.dynamic().setTranslation(0, 5, 0));
world.createCollider(RAPIER.ColliderDesc.ball(0.5), ball);
world.step();                                         // 1/60 s; ball.translation() is where it is now
```

## Jolt in the browser

`import initJolt from 'jolt-physics'; const Jolt = await initJolt();` Names are those of the C++ manual. What you make with `new Jolt...` you must release with `Jolt.destroy(...)`, or memory grows. three.js wraps both: `three/addons/physics/RapierPhysics.js` and `JoltPhysics.js`; these load the library from a CDN while running.

## Paths

```js
import { init, NavMeshQuery } from 'recast-navigation';
import { generateSoloNavMesh } from 'recast-navigation/generators';
await init();
const { success, navMesh, error } = generateSoloNavMesh(positions, indices, { cs: 0.2, ch: 0.2, walkableRadius: 2, walkableHeight: 9, walkableClimb: 2 });
const { path } = new NavMeshQuery(navMesh).computePath(start, end);
```

The walkable sizes count cells, not metres: radius 0.4 m at `cs` 0.2 is 2. For many characters use `Crowd` and call `crowd.update(dt)` each frame.

## Rules that save hours

- Step with a fixed time (1/60 s): add up real time and step as often as it fits. Draw between the last two states.
- One unit is one metre. Things 0.01 or 1000 units big shake or fall through.
- Fast small things pass through walls: turn on continuous collision for them.

## Check it

All of this runs in Node without a screen, so write a test: drop a ball and see that it comes to rest on the floor at its radius; run it twice and compare; ask for a path around a wall and see that no point lies inside it, and that a closed room gives no path.
