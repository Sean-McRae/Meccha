// What goes into the installers: the vendored files copy-vendor writes now,
// and none that an older version left in the folder.
const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');

test('macOS says plainly what the microphone, the sound of programs and the camera are for', () => {
  const said = require('../package.json').build.mac.extendInfo;
  assert.match(said.NSMicrophoneUsageDescription, /only after you press the microphone or start voice mode/);
  assert.match(said.NSAudioCaptureUsageDescription, /what a program plays.*never uses the microphone/);
  assert.match(said.NSCameraUsageDescription, /only after you ask for it.*keeps none unless you ask/);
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

test('an app without those words does not pass, in a trial or in a release', () => {
  const { madeForMac } = require('../main/made-for-mac.js');
  const { extendInfo } = require('../package.json').build.mac;
  const passes = (said) => { const all = []; madeForMac('Meccha.app', (_name, ok) => all.push(ok), () => said); return all; };
  assert.deepEqual(passes(extendInfo), [true, true, true]);
  assert.deepEqual(passes({ NSMicrophoneUsageDescription: 'This app needs access to the microphone' }), [false, false, false]);
  const flow = require('node:fs').readFileSync(require('node:path').join(__dirname, '../../.github/workflows/desktop.yml'), 'utf8');
  const step = flow.split('      - ').find((one) => one.includes('made-for-mac.js'));
  assert.ok(step && !/outputs\.tag/.test(step), 'the check must not depend on the tag');
});

test('every file of the main process can be read, also those only the play test loads', () => {
  const vm = require('node:vm');
  const dir = path.join(__dirname, '..', 'main');
  for (const file of fs.readdirSync(dir).filter((name) => name.endsWith('.js'))) {
    const text = fs.readFileSync(path.join(dir, file), 'utf8');
    assert.doesNotThrow(() => new vm.Script(`(function () {${text}\n})`, { filename: file }));
  }
});
