// What goes into the installers: the vendored files copy-vendor writes now,
// and none that an older version left in the folder.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');

test('macOS says plainly what the microphone and the sound of programs are for', () => {
  const said = require('../package.json').build.mac.extendInfo;
  assert.match(said.NSMicrophoneUsageDescription, /only after you press the microphone/);
  assert.match(said.NSAudioCaptureUsageDescription, /what a program plays.*never uses the microphone/);
});

test('only vendored files that are still written are packed', () => {
  const { FileMatcher } = require('app-builder-lib/out/fileMatcher');
  const matcher = new FileMatcher(root, path.join(root, 'dist', 'app'), (text) => text, require('../package.json').build.files);
  const filter = matcher.createFilter();
  const packed = (file, dir = false) => filter(path.join(root, file), { isDirectory: () => dir, isFile: () => !dir });

  for (const file of ['renderer/index.html', 'renderer/js/main.js', 'preload.js', 'main/chat.js', 'renderer/vendor/fonts/geist-latin-wght-normal.woff2']) assert.ok(packed(file), file);
  assert.ok(packed('renderer/vendor', true) && packed('renderer/vendor/fonts', true), 'the folders are walked');
  for (const file of ['renderer/vendor/xterm.js', 'renderer/vendor/xterm.css', 'renderer/vendor/addon-fit.js']) assert.ok(!packed(file), file);

  const script = fs.readFileSync(path.join(__dirname, 'copy-vendor.js'), 'utf8');
  const written = [...script.matchAll(/'([\w.-]+)'\](?:,|$)/gm), ...script.matchAll(/path\.join\(out, '([\w.-]+)'\), /g)].map((m) => m[1]);
  assert.ok(written.includes('highlight.js') && written.includes('fonts.css') && written.includes('LICENSES.txt'), String(written));
  for (const file of written) assert.ok(packed(`renderer/vendor/${file}`), `${file} is written by copy-vendor, and has to be packed`);
});
