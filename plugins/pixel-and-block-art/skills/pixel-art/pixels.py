#!/usr/bin/env python3
"""pixels.py DRAWING.json OUT: writes OUT.png (frames side by side), OUT.json and OUT-big.png (8 times larger)."""
import json, os, struct, sys, zlib


def png(path, rows):
    def part(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    size = struct.pack(">IIBBBBB", len(rows[0]), len(rows), 8, 6, 0, 0, 0)
    data = zlib.compress(b"".join(b"\0" + b"".join(row) for row in rows), 9)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", size) + part(b"IDAT", data) + part(b"IEND", b""))


drawing, out = json.load(open(sys.argv[1], encoding="utf-8")), sys.argv[2]
colours = {k: bytes.fromhex(v.lstrip("#").ljust(8, "f")) for k, v in drawing["colours"].items()} | {".": b"\0\0\0\0"}
frames = drawing["frames"]
wide, high = len(frames[0][0]), len(frames[0])
for n, frame in enumerate(frames, 1):
    for y, row in enumerate(frame, 1):
        if len(row) != wide or len(frame) != high:
            sys.exit(f"frame {n}, row {y}: {len(row)} wide and {len(frame)} high; the first frame is {wide} by {high}")
        if unknown := set(row) - set(colours):
            sys.exit(f"frame {n}, row {y}: no colour for {sorted(unknown)}")
rows = [[colours[c] for frame in frames for c in frame[y]] for y in range(high)]
os.makedirs(os.path.dirname(out) or ".", exist_ok=True)
png(out + ".png", rows)
png(out + "-big.png", [[c for c in row for _ in range(8)] for row in rows for _ in range(8)])
sheet = [{"x": n * wide, "y": 0, "w": wide, "h": high, "ms": drawing.get("ms", 100)} for n in range(len(frames))]
json.dump({"image": os.path.basename(out) + ".png", "frames": sheet}, open(out + ".json", "w"), indent=1)
print(f"{len(frames)} frames of {wide} by {high}: {out}.png, {out}.json, {out}-big.png")
