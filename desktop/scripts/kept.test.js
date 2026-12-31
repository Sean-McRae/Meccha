'use strict';

// What Meccha keeps of a chat on the disk: what the window says of it, and
// that nothing is deleted but by the person's own click.

const { test, after, before } = require('node:test');
const assert = require('node:assert/strict');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-kept-test-'));
after(() => fs.rmSync(work, { recursive: true, force: true }));
process.env.MECCHA_CONFIG_DIR = path.join(work, 'config');
fs.mkdirSync(process.env.MECCHA_CONFIG_DIR);

const electron = { app: { isPackaged: false, getPath: () => work }, ipcMain: { handle() {}, on() {} }, net: {}, shell: {} };
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));
const cli = require('../main/cli.js');
const asked = [];
let answer = { ok: true, data: {} };
cli.cliJson = async (args) => { asked.push(args); return answer; };
const kept = require('../main/kept.js');

let page;
before(async () => {
  globalThis.window = { addEventListener() {}, meccha: { initial: {} } };
  page = await import('../renderer/js/kept-pictures.js');
});

test('looking never deletes, and an id is no option', async () => {
  asked.length = 0;
  answer = { ok: true, data: { pictures: 3, bytes: 5000, in_use: 1, working: 0, id: 'abc-1', session_bytes: 9000 } };
  assert.deepEqual(await kept.pictures({ id: 'abc-1', cwd: work, remove: true }), { ok: true, ...answer.data });
  assert.deepEqual(asked[0], ['sessions', 'pictures', 'abc-1', '--json', '--cwd', work]);
  await kept.pictures({});
  assert.deepEqual(asked[1], ['sessions', 'pictures', '--json']);
  for (const id of ['--delete', '../x', 'a b', 7]) {
    assert.equal((await kept.pictures({ id, cwd: work })).ok, false);
    assert.equal((await kept.deleteChat({ id, cwd: work })).ok, false);
  }
  assert.equal((await kept.deleteChat({ cwd: work })).ok, false);
  assert.equal(asked.length, 2);
});

test('all of them go only when that is called by its name', async () => {
  asked.length = 0;
  await kept.clear();
  assert.deepEqual(asked, [['sessions', 'pictures', '--delete', '--yes', '--json']]);
});

test('a program without the command says nothing false', async () => {
  answer = { ok: false, code: 2, error: 'unrecognized subcommand' };
  const res = await kept.pictures({});
  assert.deepEqual([res.ok, res.old], [false, true]);
});

test('a deleted chat takes the pictures along that were pasted into it, and no other file', async () => {
  const dir = path.join(work, 'pasted');
  fs.mkdirSync(dir);
  const [mine, other, outside] = [path.join(dir, 'pasted-1.png'), path.join(dir, 'pasted-2.png'), path.join(work, 'photo.png')];
  for (const file of [mine, other, outside]) fs.writeFileSync(file, 'x');
  const pasted = [mine, outside, path.join(dir, '..', 'photo.png'), 5];
  answer = { ok: false, code: 1, error: 'Nothing was deleted: Meccha works in this session now.' };
  assert.equal((await kept.deleteChat({ id: 'abc-1', cwd: work, pasted })).ok, false);
  assert.ok(fs.existsSync(mine), 'the chat is still there, and so is its picture');
  answer = { ok: true, data: { id: 'abc-1' } };
  asked.length = 0;
  assert.equal((await kept.deleteChat({ id: 'abc-1', cwd: work, pasted })).ok, true);
  assert.deepEqual(asked[0], ['sessions', 'delete', 'abc-1', '--yes', '--json', '--cwd', work]);
  assert.deepEqual([mine, other, outside].map((f) => fs.existsSync(f)), [false, true, true]);
  // Only who was told that nobody can say whether it is open says that it is not.
  await kept.deleteChat({ id: 'abc-1', cwd: work, told: true });
  await kept.deleteChat({ id: 'abc-1', cwd: work, told: 'yes' });
  assert.deepEqual(asked.slice(1).map((args) => args.includes('--closed')), [true, false]);
});

test('the disk is asked for its room beside what the pictures take', async () => {
  answer = { ok: true, data: { pictures: 1, bytes: 10, in_use: 0, working: 0 } };
  const res = await kept.room();
  assert.ok(res.ok && res.bytes === 10 && res.free > 0 && res.size >= res.free, JSON.stringify(res));
});

test('a lot of room is said once: over 2 GB, or a disk that is nearly full', () => {
  const GB = 2 ** 30;
  const { tooMuch, toSay } = page;
  const disk = { free: 300 * GB, size: 1000 * GB };
  assert.equal(tooMuch({ bytes: 1.9 * GB, ...disk }), '');
  assert.equal(tooMuch({ bytes: 2.1 * GB, ...disk }), 'size');
  assert.equal(tooMuch({ bytes: 0.5 * GB, free: 3 * GB, size: 1000 * GB }), 'disk');
  assert.equal(tooMuch({ bytes: 1e6, free: 1 * GB, size: 1000 * GB }), '', 'deleting them would not help');
  assert.equal(tooMuch({ bytes: 1.9 * GB }), '', 'a disk that does not say');
  // Once each, and anew after there was room again.
  assert.deepEqual(['', 'size', 'disk'].map((said) => toSay('size', said)), [true, false, false]);
  assert.deepEqual(['', 'size', 'disk'].map((said) => toSay('disk', said)), [true, true, false]);
  assert.equal(toSay('', 'size'), false);
});

test('a notice does not lie over a question', () => {
  assert.equal(page.asksNow({ a: { asks: [] }, b: {} }), false);
  assert.equal(page.asksNow({ a: {}, b: { asks: [{ id: 1 }] } }), true);
});

test('how much goes and what stays is said in words', () => {
  const { sizeText, countText, goneText, chatGoes } = page;
  assert.deepEqual([500, 48 * 2 ** 20, 1.25 * 2 ** 30].map(sizeText), ['1 KB', '48 MB', '1.3 GB']);
  assert.deepEqual([1, 1312].map(countText), ['1 picture', '1,312 pictures']);
  assert.equal(goneText({ pictures: 2, bytes: 2 ** 21, in_use: 0, working: 0 }), '2 pictures deleted, 2 MB.');
  assert.equal(goneText({ pictures: 2, bytes: 2 ** 21, in_use: 1, working: 1 }), '2 pictures deleted, 2 MB. 1 stays because a report shows it. One chat was left out: Meccha works in it now.');
  assert.equal(goneText({ pictures: 0, bytes: 0, in_use: 3, working: 0 }), 'Nothing was deleted. 3 stay because a report shows them.');
  const all = chatGoes('The report', { pictures: 132, bytes: 40 * 2 ** 20, in_use: 3, session_bytes: 48 * 2 ** 20 }, 0).join(' ');
  assert.match(all, /The report.*132 pictures.*48 MB.*cannot be undone/);
  assert.doesNotMatch(all, /another window/);
  const untold = { pictures: 0, bytes: 0, in_use: 0, session_bytes: 9000 };
  assert.match(chatGoes('Plan', { ...untold, open: 'unknown' }, 0).join(' '), /cannot tell whether this chat is open in another window/);
  assert.doesNotMatch(chatGoes('Plan', { ...untold, open: 'open' }, 0).join(' '), /another window/, 'this window may be the one');
  assert.match(all, /report in it shows 3 of the pictures/);
  assert.doesNotMatch(chatGoes('x', { pictures: 0, bytes: 0, in_use: 0, session_bytes: 2000 }, 0).join(' '), /0 pictures|report in it/);
  assert.match(chatGoes('x', { pictures: 0, bytes: 0, in_use: 0, session_bytes: 2000 }, 2).join(' '), /2 pictures you pasted/);
});

test('of what was pasted only the pictures no other chat has go along', () => {
  const chat = (id, ...paths) => ({ id, messages: [{ role: 'user', attachments: paths.map((p) => ({ path: p })) }, { role: 'assistant', blocks: [] }] });
  const [a, b] = [chat('a', '/p/pasted-1.png', '/p/pasted-2.png'), chat('b', '/p/pasted-2.png')];
  assert.deepEqual(page.pastedOnlyIn(a, { a, b }), ['/p/pasted-1.png']);
});
