// The two Windows picture formats the brand art needs, written by hand.
// An image is { width, height, rgba, png }: rgba from the top left, png encoded.
'use strict';

const rowsUp = (height, each) => {
  for (let y = height - 1, row = 0; y >= 0; y -= 1, row += 1) each(y, row);
};

/** An icon's bitmap: 32-bit colour, then the one-bit mask older surfaces read. */
function dib({ width, height, rgba }) {
  const maskStride = Math.ceil(width / 32) * 4;
  const out = Buffer.alloc(40 + width * height * 4 + maskStride * height);
  out.writeUInt32LE(40, 0);
  out.writeInt32LE(width, 4);
  out.writeInt32LE(height * 2, 8); // colour and mask together
  out.writeUInt16LE(1, 12);
  out.writeUInt16LE(32, 14);
  out.writeUInt32LE(out.length - 40, 20);
  const mask = 40 + width * height * 4;
  rowsUp(height, (y, row) => {
    for (let x = 0; x < width; x += 1) {
      const from = (y * width + x) * 4;
      const to = 40 + (row * width + x) * 4;
      out[to] = rgba[from + 2];
      out[to + 1] = rgba[from + 1];
      out[to + 2] = rgba[from];
      out[to + 3] = rgba[from + 3];
      if (rgba[from + 3] < 128) out[mask + row * maskStride + (x >> 3)] |= 0x80 >> (x & 7);
    }
  });
  return out;
}

/** An .ico: bitmaps under 64px, which some Windows surfaces insist on, PNG from there. */
function ico(images) {
  const bodies = images.map((image) => (image.width < 64 ? dib(image) : image.png));
  const head = Buffer.alloc(6 + 16 * images.length);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(images.length, 4);
  let offset = head.length;
  images.forEach(({ width, height }, i) => {
    const at = 6 + 16 * i;
    head[at] = width % 256; // 0 stands for 256
    head[at + 1] = height % 256;
    head.writeUInt16LE(1, at + 4);
    head.writeUInt16LE(32, at + 6);
    head.writeUInt32LE(bodies[i].length, at + 8);
    head.writeUInt32LE(offset, at + 12);
    offset += bodies[i].length;
  });
  return Buffer.concat([head, ...bodies]);
}

/** A plain 24-bit .bmp, the only kind NSIS shows. */
function bmp24({ width, height, rgba }) {
  const stride = Math.ceil((width * 3) / 4) * 4;
  const out = Buffer.alloc(54 + stride * height);
  out.write('BM', 0, 'latin1');
  out.writeUInt32LE(out.length, 2);
  out.writeUInt32LE(54, 10);
  out.writeUInt32LE(40, 14);
  out.writeInt32LE(width, 18);
  out.writeInt32LE(height, 22);
  out.writeUInt16LE(1, 26);
  out.writeUInt16LE(24, 28);
  out.writeUInt32LE(stride * height, 34);
  out.writeInt32LE(2835, 38); // 72 dpi
  out.writeInt32LE(2835, 42);
  rowsUp(height, (y, row) => {
    for (let x = 0; x < width; x += 1) {
      const from = (y * width + x) * 4;
      const to = 54 + row * stride + x * 3;
      out[to] = rgba[from + 2];
      out[to + 1] = rgba[from + 1];
      out[to + 2] = rgba[from];
    }
  });
  return out;
}

module.exports = { ico, bmp24 };
