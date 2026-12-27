#!/usr/bin/env python3
"""boxes.py MODEL.json OUT: writes OUT.bbmodel for Blockbench and OUT.glb, from a list of boxes."""
import json, math, os, struct, sys, uuid

model, out = json.load(open(sys.argv[1], encoding="utf-8")), sys.argv[2]
SIDES = {"north": ((0, 0, -1), (1, 0, 0), (0, 1, 0)), "south": ((0, 0, 1), (0, 1, 0), (1, 0, 0)),
         "east": ((1, 0, 0), (0, 0, 1), (0, 1, 0)), "west": ((-1, 0, 0), (0, 1, 0), (0, 0, 1)),
         "up": ((0, 1, 0), (1, 0, 0), (0, 0, 1)), "down": ((0, -1, 0), (0, 0, 1), (1, 0, 0))}


def turned(p, turn, about):
    x, y, z = (a - b for a, b in zip(p, about))
    a, b, c = (math.radians(t) for t in turn)
    y, z = y * math.cos(a) - z * math.sin(a), y * math.sin(a) + z * math.cos(a)
    x, z = x * math.cos(b) + z * math.sin(b), -x * math.sin(b) + z * math.cos(b)
    x, y = x * math.cos(c) - y * math.sin(c), x * math.sin(c) + y * math.cos(c)
    return [x + about[0], y + about[1], z + about[2]]


def linear(byte):
    v = byte / 255
    return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4


elements, nodes, meshes, materials, views, accessors, data, seen = [], [], [], [], [], [], b"", []


def store(numbers, kind, shape, target):
    global data
    raw = struct.pack(f"<{len(numbers) * len(numbers[0])}{kind}", *(v for n in numbers for v in n))
    views.append({"buffer": 0, "byteOffset": len(data), "byteLength": len(raw), "target": target})
    accessors.append({"bufferView": len(views) - 1, "componentType": 5126 if kind == "f" else 5123, "count": len(numbers), "type": shape})
    if shape == "VEC3":
        accessors[-1] |= {"min": [min(c) for c in zip(*numbers)], "max": [max(c) for c in zip(*numbers)]}
    data += raw + b"\0" * (-len(raw) % 4)
    return len(accessors) - 1


for part in model["parts"]:
    low, high = part["from"], part["to"]
    if any(a >= b for a, b in zip(low, high)):
        sys.exit(f"{part['name']}: every number of 'from' must be smaller than the same one of 'to'")
    turn, about = part.get("turn", [0, 0, 0]), part.get("about", [(a + b) / 2 for a, b in zip(low, high)])
    colour = part.get("colour", "#cccccc")
    rgb = [round(linear(b), 4) for b in bytes.fromhex(colour.lstrip("#"))]
    elements.append({"name": part["name"], "type": "cube", "uuid": str(uuid.uuid4()), "from": low, "to": high,
                     "rotation": turn, "origin": about, "color": len(elements) % 8, "box_uv": False,
                     "faces": {side: {"uv": [0, 0, 16, 16], "texture": None} for side in SIDES}})
    points, normals, corners = [], [], []
    for out_, u, v in SIDES.values():
        start = len(points)
        for s, t in ((0, 0), (1, 0), (1, 1), (0, 1)):
            pick = [o > 0 or (s and a) or (t and b) for o, a, b in zip(out_, u, v)]
            p = turned([h if k else l for l, h, k in zip(low, high, pick)], turn, about)
            seen.append(p)
            points.append([c / 16 for c in p])
            normals.append(turned(out_, turn, [0, 0, 0]))
        corners += [[start, start + 2, start + 1], [start, start + 3, start + 2]] if (u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]) != out_ else [[start, start + 1, start + 2], [start, start + 2, start + 3]]
    materials.append({"name": colour, "pbrMetallicRoughness": {"baseColorFactor": rgb + [1], "metallicFactor": 0, "roughnessFactor": 0.9}})
    shape = {"attributes": {"POSITION": store(points, "f", "VEC3", 34962), "NORMAL": store(normals, "f", "VEC3", 34962)},
             "indices": store([[i] for c in corners for i in c], "H", "SCALAR", 34963), "material": len(materials) - 1}
    meshes.append({"name": part["name"], "primitives": [shape]})
    nodes.append({"name": part["name"], "mesh": len(meshes) - 1})

os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
json.dump({"meta": {"format_version": "5.0", "model_format": "free", "box_uv": False}, "name": model.get("name", "model"),
           "resolution": {"width": 16, "height": 16}, "elements": elements, "groups": [],
           "outliner": [e["uuid"] for e in elements], "textures": []}, open(out + ".bbmodel", "w"))
gltf = {"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": list(range(len(nodes)))}], "nodes": nodes, "meshes": meshes,
        "materials": materials, "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": len(data)}]}
text = json.dumps(gltf).encode()
text += b" " * (-len(text) % 4)
with open(out + ".glb", "wb") as f:
    f.write(struct.pack("<4sII", b"glTF", 2, 28 + len(text) + len(data)))
    f.write(struct.pack("<I4s", len(text), b"JSON") + text + struct.pack("<I4s", len(data), b"BIN\0") + data)
ends = [(min(c), max(c)) for c in zip(*seen)]
print(f"{len(elements)} boxes, {' by '.join(f'{b - a:g}' for a, b in ends)} units (x, y, z), lowest point y = {ends[1][0]:g}: {out}.bbmodel, {out}.glb")
