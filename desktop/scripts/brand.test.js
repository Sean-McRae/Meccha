'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { ico, bmp24 } = require('./brand-files.js');

const build = path.join(__dirname, '..', 'build');
const pixel = (width, height, rgba) => ({ width, height, rgba: Buffer.concat(Array(width * height).fill(Buffer.from(rgba))), png: Buffer.from('png') });

const entries = (file) =>
  Array.from({ length: file.readUInt16LE(4) }, (_, i) => {
    const at = 6 + 16 * i;
    const offset = file.readUInt32LE(at + 12);
    return { size: file[at] || 256, body: file.subarray(offset, offset + file.readUInt32LE(at + 8)) };
  });

test('small icons are bitmaps with a mask, large ones PNG', () => {
  const [small, large] = entries(ico([pixel(16, 16, [1, 2, 3, 255]), pixel(256, 256, [1, 2, 3, 255])]));
  assert.equal(small.size, 16);
  assert.equal(small.body.length, 40 + 16 * 16 * 4 + 16 * 4);
  assert.equal(small.body.readInt32LE(8), 32);
  assert.deepEqual([...small.body.subarray(40, 44)], [3, 2, 1, 255]);
  assert.equal(large.size, 256);
  assert.equal(large.body.toString(), 'png');
});

test('see-through pixels are masked', () => {
  const [entry] = entries(ico([pixel(16, 16, [0, 0, 0, 0])]));
  assert.deepEqual([...entry.body.subarray(40 + 1024, 40 + 1028)], [255, 255, 0, 0]);
});

test('bmp rows are padded to four bytes and go from the bottom up', () => {
  const image = { width: 1, height: 2, rgba: Buffer.from([1, 2, 3, 255, 4, 5, 6, 255]) };
  const file = bmp24(image);
  assert.equal(file.length, 54 + 8);
  assert.deepEqual([...file.subarray(54)], [6, 5, 4, 0, 3, 2, 1, 0]);
});

test('the built files have the sizes electron-builder and NSIS ask for', () => {
  assert.deepEqual(entries(fs.readFileSync(path.join(build, 'icon.ico'))).map((e) => e.size), [16, 20, 24, 32, 40, 48, 64, 128, 256]);
  for (const [name, w, h] of [['installerSidebar', 164, 314], ['uninstallerSidebar', 164, 314], ['installerHeader', 150, 57]]) {
    const file = fs.readFileSync(path.join(build, `${name}.bmp`));
    assert.deepEqual([file.readInt32LE(18), file.readInt32LE(22), file.readUInt16LE(28)], [w, h, 24]);
  }
  for (const name of ['icon.png', 'icon-mac.png']) assert.equal(fs.readFileSync(path.join(build, name)).readUInt32BE(16), 1024);
});

test('the drawings are plain shapes: no ids, no scripts, nothing from outside', async () => {
  const { DRAWINGS } = await import('../renderer/js/brand.js');
  const { LOGO, logoShapes } = await import('../renderer/js/logo.js');
  const all = { ...DRAWINGS, logo: logoShapes(LOGO.full, '#000', '#fff'), 'small logo': logoShapes(LOGO.small, '#000', '#fff') };
  for (const [name, markup] of Object.entries(all)) {
    assert.doesNotMatch(markup, /\sid=|url\(|href|<script|\son\w+=|NaN|undefined/, name);
  }
});
