---
name: photo-to-3d
description: Turns one picture of a thing into a textured 3D model file (GLB) with a model that runs on this computer. Use when someone wants a photo, drawing or product picture as a 3D object for a game, a scene or a web page. Needs Linux and an NVIDIA card with 24 GB.
---

# A 3D model from one picture

TRELLIS.2 by Microsoft (code and main model MIT).

## Look at the machine first

```bash
uname -s; nvidia-smi --query-gpu=name,memory.total --format=csv; df -h ~; command -v conda
```

It needs Linux, an NVIDIA card with at least 24 GB, the CUDA toolkit (12.4 advised) to build parts of it, conda, and about 40 GB of disk (the model is 16 GB). If any of these is missing, stop and say so. Then offer what works without them: modelling the thing in Blender from the picture, or a service the person already uses.

## What the person must know before you install

- Two helper models are behind an agreement on Hugging Face: `facebook/dinov3-vitl16-pretrain-lvd1689m` (someone there approves it by hand) and `briaai/RMBG-2.0`, which cuts out the background. The person asks for access with their own account and signs in with `hf auth login`; never ask for the key in the chat.
- RMBG-2.0 has a licence of its own, and nvdiffrast, which draws the result, is for non-commercial use only. For paid work they must check both.

## Install once

```bash
git clone --recursive https://github.com/microsoft/TRELLIS.2 ~/.local/share/trellis2
cd ~/.local/share/trellis2 && git checkout 75fbf0183001ed9876c8dbb35de6b68552ee08bd && git submodule update --init --recursive
. ./setup.sh --new-env --basic --flash-attn --nvdiffrast --nvdiffrec --cumesh --o-voxel --flexgemm
```

The last line must be sourced in bash as written, and takes long. If one part fails, run it again with only that part's flag.

## Make the model

```python
# make.py picture.png thing.glb: run in ~/.local/share/trellis2 with: conda run -n trellis2 python make.py ...
import os, sys
os.environ["PYTORCH_CUDA_ALLOC_CONF"] = "expandable_segments:True"
from PIL import Image
from trellis2.pipelines import Trellis2ImageTo3DPipeline
import o_voxel

pipeline = Trellis2ImageTo3DPipeline.from_pretrained("microsoft/TRELLIS.2-4B")
pipeline.cuda()
mesh = pipeline.run(Image.open(sys.argv[1]))[0]
mesh.simplify(16777216)
glb = o_voxel.postprocess.to_glb(
    vertices=mesh.vertices, faces=mesh.faces, attr_volume=mesh.attrs, coords=mesh.coords,
    attr_layout=mesh.layout, voxel_size=mesh.voxel_size, aabb=[[-0.5] * 3, [0.5] * 3],
    decimation_target=200000, texture_size=2048, remesh=True, remesh_band=1, remesh_project=0, verbose=True)
glb.export(sys.argv[2], extension_webp=False)
```

- One thing, whole, sharp, seen a little from the side, on a plain background. The unseen back is guessed.
- `decimation_target` is the number of faces: 1000000 for a close look, 20000 to 50000 for a game.
- It comes out one unit big and in one piece: scale it, and do not expect doors or wheels to be separate.

## Check it

Open the file, render it from the front, both sides, the back and above, and look: compare the front with the picture, and look for holes and a melted back. See-through parts are written opaque; connect the texture's alpha by hand.
