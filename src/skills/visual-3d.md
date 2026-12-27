---
name: visual-3d
description: Makes 3D scenes and games look real: light, PBR materials, surface detail, atmosphere and post effects, checked against references.
user-invocable: false
---
# A 3D scene that looks real

A viewer can tell a toy from a real scene in half a second. The gap is rarely
one missing effect; it is a pipeline of light, material and surface detail
that was skipped. Build it in this order, then make it earn its keep by
screenshot checks.

## 0. Start from the best real thing you can get

For anything real (a vehicle, a person, a building, terrain, a product), the
field standard is a real model plus real materials and environment, then light,
camera and motion. Hand-coding geometry from primitives has a low ceiling: it
reads as a blockout or clay no matter how good the shader is. So:

- Look for a suitable open or CC0 asset first: the engine's own example models,
  public sample-asset libraries, HDRI and PBR texture libraries, 3D asset
  marketplaces with free licences, the project's own assets. Check the licence
  and credit it.
- Use the real asset as the base, then make it yours: refit proportions, paint,
  trim, damage, scene, lighting and animation. Do not deliver an untouched
  download; deliver the composed, finished result.
- If you must build geometry procedurally (the task is to write geometry, or
  no asset fits), treat it as a blockout: split it into real panels, cut real
  openings for lights and intakes, and ground contact surfaces with shadows.
  A smooth loft with flat fan caps and decal lights reads as a clay model.
- Get real measurements and photographs and compare by overlaying silhouettes
  at the same framing, not by reading numbers and hoping.

## 1. Why a 3D game looks fake

- Flat colour on flat shapes: `MeshBasicMaterial` or untextured lambert looks
  like plastic made in 1995. Every visible surface needs a lit material that
  reacts to light.
- No light story: one ambient light everywhere, no key light, no shadows, no
  reflections. The eye reads shape from light falloff and shadow.
- Empty void: nothing above the horizon, no ground detail, no fog or
  atmosphere, no particles. Real space has depth cues even when it is dark.
- Perfect geometry: spheres that are perfect spheres, edges that are razor
  cubes, no bumps, no chips, no wear. A surface is defined by its texture
  (colour, roughness, normal) as much as its outline.
- Wrong scale and speed: objects at one scale, camera at one distance,
  everything moving at one speed. Add near/mid/far layers and varying speed.

## 2. Pipeline, in order

1. **Renderer**: `renderer.outputColorSpace = SRGBColorSpace` and
   `renderer.toneMapping = ACESFilmicToneMapping`, with exposure tuned by
   eye. Set `setPixelRatio(Math.min(devicePixelRatio, 2))`. Turns and edges
   alias without this; whites blow out.
2. **Light and environment**: a key light with shadows, a weaker cool fill
   from the opposite side, and a rim light behind the subject. For any
   reflective or metallic surface add an environment map (PMREM from an HDRI
   or `RoomEnvironment`); metal with no environment is black.
3. **Materials**: `MeshStandardMaterial` or `MeshPhysicalMaterial` with
   albedo, roughness and metalness. A real surface has *maps*, not plain
   colour: generate colour, normal and roughness textures with a small script
   (`CanvasTexture` for the browser, noise or a generated image offline). Set
   `normalScale` and `roughness` so highlights break up across the surface.
   `metalness` is 1 for bare metal, near 0 for stone, wood and cloth.
4. **Surface detail**: add geometric detail where the silhouette shows it:
   rounded bevels (`RoundedBoxGeometry`), subdivided meshes with vertex
   displacement, `displacementMap`, or a normal map for small bumps.
5. **World**: sky or star background, ground with variation, mid-ground
   landmarks, fog or aerial perspective tying depth together. Near, middle
   and far layers.
6. **Motion and effects**: particles for dust/sparks/thrust, emissive parts,
   bloom/tone mapping, then camera motion with weight (acceleration, shake,
   easing). Still scenes look like toys; small continuous motion sells scale.
7. **Post**: `EffectComposer` -> `RenderPass` -> `UnrealBloomPass` ->
   `OutputPass` in three.js. Bloom is subtle: threshold high, strength low,
   otherwise everything glows like neon soup. OutputPass is what applies the
   renderer's tone mapping and colour space.

## 3. Techniques people name, and what each fixes

- **Displacement mapping**: dents and shape changes on a dense mesh
  (`material.displacementMap`, or vertex offsets in a shader). A low-poly
  mesh cannot show it; subdivide first.
- **Normal mapping**: fine bumps and craters on each face without more
  triangles. Author or generate a normal map; flat colour plus normal map
  still needs roughness variation to look right.
- **GPU instancing**: thousands of copies in one draw call
  (`THREE.InstancedMesh`, per-instance matrix and colour). Rocks, asteroids,
  debris, crowds. Keep per-frame CPU work to matrix updates.
- **Metalness / roughness**: PBR gives one light model across all surfaces.
  Metal is reflective and coloured in highlights; rough surfaces scatter
  broad soft highlights, smooth ones hold sharp reflections.
- **Shadow mapping**: a `DirectionalLight` or `SpotLight` with `castShadow`
  and `PCFSoftShadowMap`; tune the shadow camera frustum and bias so shadows
  are crisp without acne. Ground contact shadows are what make objects sit
  in the world.
- **Procedural stars**: `THREE.Points` with a round sprite/shader, varied
  size, brightness and slight colour temperature; a few thousand, not ten.
  A star field that rotates slowly reads better than a static texture.
- **Volumetric nebula**: layered transparent sprites or a shader on a large
  sphere/skybox. Build from noise (fbm), use additive or normal blending with
  low alpha, and keep colour values below the bloom threshold except at the
  hot core. A single flat cloud plane looks like fog on a card.
- **Atmospheric scattering**: `FogExp2` or linear fog tinted to the sky, plus
  a sky shader (Rayleigh/Mie) where the camera looks at the horizon. Aerial
  perspective separates near from far.
- **Particle dust**: `Points` or small instanced quads with additive blending,
  moving past the camera; streaks along velocity are better than round dots.
- **Emissive engines**: emissive colour above 1.0 plus bloom on the exhaust;
  pair it with a flickering point light so the glow lands on nearby geometry.
- **Anamorphic bloom**: horizontal streak glow around bright sources. A
  standard bloom pass plus a horizontal blur of the brightest pass is enough;
  keep it for the few brightest objects.
- **Filmic tone mapping**: `ACESFilmicToneMapping` (or AgX where available)
  compresses highlights instead of clipping them, so the sun and engines
  burn out gracefully. Tune exposure after every light change.

## 4. In the browser (three.js)

- Open the version's docs (`threejs.org/docs` or the package's own files);
  classes and add-on paths change. Add-ons load from `three/addons/...`.
- Check the installed version before writing an import map or a post chain.
  If a pass misbehaves, look at its source in `node_modules`.
- Draw budget: keep draw calls low with instancing and merged geometry,
  cap pixel ratio, and measure frames per second, not just "it runs".

## 5. Check it like a viewer

1. Capture screenshots at the start, a busy moment and the end, at the real
   camera, not a debug orbit. Read them yourself; zoom into the main object.
2. Put a screenshot beside a real reference of the same subject (a game or
   render found during research, not one from memory). Run Compare with the
   reference as reference and the screenshot as result; blind puts yours
   among several real ones unlabelled. List what differs first by first:
   silhouette, light direction, material response, density, colour, motion.
3. Run a critic agent with the request, the screenshots and the reference.
   Fix the biggest difference, then look again.
4. Test at two resolutions and with the page at rest, to catch a flat fill,
   a blank canvas, a broken shader or a scene that only works on one GPU.

## 6. Common failures

- Bloom on everything: threshold too low; raise it and tone down strength.
- Black metal: no environment map, or `metalness=1` with no reflections.
- Shadows floating or missing: shadow camera too small/large, ground not
  receiving shadows, bias wrong.
- A single boring material on everything: vary roughness, tint and normal
  detail across surfaces.
- Detail only at one distance: add normal maps for close-up and silhouettes
  or displacement for the outline.
- "Looks fine in the editor, ugly in the game": check the real camera, the
  real lighting and the moving frame before delivering.
