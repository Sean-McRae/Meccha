'use strict';

// Which pictures a chat's steps brought, what is said of them, and where one
// stands when it is large.

const { test, before } = require('node:test');
const assert = require('node:assert/strict');

let pictures;
let view;
let large;
let saved;
before(async () => {
  globalThis.window = { addEventListener() {}, meccha: { initial: {} } };
  await import('../renderer/js/chat/transcript.js');
  pictures = await import('../renderer/js/chat/pictures.js');
  view = await import('../renderer/js/chat/view.js');
  large = await import('../renderer/js/chat/large.js');
  saved = await import('../renderer/js/chat/saved.js');
});

const ROOT = 'C:\\code\\atlas';
const seen = (path, fields = {}) => ({ source: 'browser', path, width: 100, height: 50, pointer: null, click: false, what: '', app: '', at: 5, ...fields });
const step = (name, fields = {}) => ({ type: 'tool', id: 't1', name, input: {}, status: 'ok', result: '', ...fields });

test('a step has each picture once, with the last act on it', () => {
  const block = step('Browser', { views: [seen('a.png'), seen(null, { what: 'Wait' }), seen('a.png', { what: 'Click “Save”', pointer: [1, 2] }), seen('b.png')] });
  assert.deepEqual(pictures.picturesOf(block, ROOT).map((p) => [p.path, p.words, p.file]), [['a.png', 'Clicked Save in the browser', 'a.png'], ['b.png', 'A page in the browser', 'b.png']]);
  assert.deepEqual(pictures.picturesOf({ type: 'text', text: 'x' }), []);
  assert.deepEqual(pictures.picturesOf(step('Bash')), []);
});

test('a picture that was read opens as the file it is, also in a chat from before', () => {
  const read = (fields) => pictures.picturesOf(step('Read', { input: { file_path: 'shots/a.png' }, ...fields }), ROOT);
  const [was] = read({ result: 'Image shots/a.png: PNG, 640x480 pixels, 9 bytes.', endedAt: 7 });
  assert.deepEqual([was.path, was.file, was.width, was.height, was.at, was.words], ['C:\\code\\atlas/shots/a.png', 'C:\\code\\atlas/shots/a.png', 640, 480, 7, 'Read shots/a.png']);
  const [now] = read({ views: [seen('kept.png', { source: 'step' })] });
  assert.deepEqual([now.path, now.file], ['kept.png', 'C:\\code\\atlas/shots/a.png'], 'shown as Meccha saw it');
  assert.deepEqual(read({ status: 'running' }), []);
  assert.deepEqual(read({ status: 'error' }), []);
  assert.deepEqual(pictures.picturesOf(step('Read', { input: { file_path: 'a.txt' } }), ROOT), []);
});

test('a helper is named, and the chat has all of them in order', () => {
  const chat = { workspace: ROOT, messages: [
    { role: 'user', text: 'x' },
    { role: 'assistant', endedAt: 9, blocks: [step('Agent', { views: [seen('h.png', { helper: 'Look at the page', what: 'Scroll down' })] }), step('mcp__design__frame', { views: [seen('m.png', { source: 'step', at: 0 })] })] },
  ] };
  assert.deepEqual(pictures.chatPictures(chat).map((p) => [p.path, p.words, p.at]), [['h.png', 'Look at the page: Scrolled down in the browser', 5], ['m.png', 'Used design: frame', 9]]);
  assert.deepEqual(pictures.chatPictures(null), []);
});

test('an act as somebody would tell it', () => {
  const say = (what, fields = {}) => view.viewWords({ source: 'computer', what, app: '', ...fields });
  assert.equal(say('Click “Save”', { app: 'Mail' }), 'Clicked Save in Mail');
  assert.equal(say('Type into "Name", Press Enter'), 'Typed into Name, pressed Enter on your computer');
  assert.equal(say('Look at the page', { source: 'browser' }), 'Looked at the page');
  assert.equal(say('Click [4]', { source: 'browser' }), 'Clicked in the browser');
  assert.equal(say('Zwei Schritte', { source: 'browser' }), 'Zwei Schritte, in the browser', 'words it does not know stay as they are');
  assert.equal(say(''), 'Your screen');
  assert.equal(say('', { app: 'Mail' }), 'Mail');
  // Nobody looks for it on theirs.
  assert.equal(say('Click “Save”', { app: 'Mail', screen: 'own' }), 'Clicked Save in Mail on its own screen');
  assert.equal(say('Press Enter', { screen: 'own' }), 'Pressed Enter on its own screen');
  assert.equal(say('', { screen: 'own' }), 'Its own screen');
});

test('the small copy shows the place that was clicked', () => {
  const part = (width, height, pointer) => Object.values(pictures.partOf({ width, height, pointer }, 60 / 36)).map(Math.round);
  assert.deepEqual(part(1500, 900, null), [0, 0, 1500, 900]);
  assert.deepEqual(part(1500, 900, [750, 450]), [480, 288, 540, 324]);
  assert.deepEqual(part(1500, 900, [1499, 899]), [960, 576, 540, 324], 'and never what is beside the picture');
  assert.deepEqual(part(300, 1000, null), [0, 205, 300, 180], 'of a tall one the upper part');
  assert.deepEqual(part(300, 150, [10, 10]), [0, 0, 250, 150], 'a small one as it is');
  assert.deepEqual(part(1500, 900, [5000, 1]), [0, 0, 1500, 900]);
});

test('a large picture is whole, comes nearer at the pointer, and keeps its edges at the edges', () => {
  const room = { width: 1048, height: 654 };
  const size = { width: 2000, height: 1000 };
  const whole = large.fit(2000, 1000, room);
  assert.deepEqual([whole.scale, whole.x], [0.5, 24]);
  assert.equal(large.fit(100, 100, room, 2).scale, 0.5, 'never larger than its real pixels');
  const at = { x: 500, y: 300 };
  const near = large.zoomed(whole, 2, at, size, room);
  assert.ok(Math.abs((at.x - near.x) / 2 - (at.x - whole.x) / 0.5) < 1e-6);
  assert.equal(large.zoomed({ scale: 2, x: 500, y: 0 }, 2, { x: 0, y: 0 }, size, room).x, 0);
  assert.equal(large.zoomed({ scale: 2, x: -9999, y: 0 }, 2, { x: 0, y: 0 }, size, room).x, 1048 - 4000);
});

test('the pictures of a saved session belong to the step before them', () => {
  const image = (path) => ({ type: 'image', path, width: 4, height: 3 });
  const use = (id, name, input = {}) => ({ type: 'tool_use', id, name, input });
  const result = (id) => ({ type: 'tool_result', tool_use_id: id, content: 'ok' });
  const got = saved.messagesFromCli({ messages: [
    { role: 'user', said: 'look', content: [{ type: 'text', text: 'look' }, image('mine.png')], at: '2026-03-02T10:00:00Z' },
    { role: 'assistant', content: [use('a', 'Browser', { action: 'click' }), use('b', 'Read', { file_path: 'x.png' })], at: '2026-03-02T10:01:00Z' },
    { role: 'user', said: '', content: [result('a'), image('1.png'), image('2.png'), result('b'), image('3.png'), { type: 'image' }], at: '2026-03-02T10:02:00Z' },
  ] });
  const chat = { workspace: ROOT, messages: got };
  assert.deepEqual(pictures.chatPictures(chat).map((p) => [p.path, p.source, p.words, p.at]), [
    ['1.png', 'browser', 'Clicked in the browser', Date.parse('2026-03-02T10:02:00Z')],
    ['2.png', 'browser', 'Clicked in the browser', Date.parse('2026-03-02T10:02:00Z')],
    ['3.png', 'step', 'Read x.png', Date.parse('2026-03-02T10:02:00Z')],
  ]);
});
