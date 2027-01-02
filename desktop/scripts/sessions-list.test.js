'use strict';

// The list of saved sessions: what is read of it again, and what of that the
// window is told.

const { test, after, beforeEach } = require('node:test');
const assert = require('node:assert/strict');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-sessions-test-'));
process.env.MECCHA_CONFIG_DIR = path.join(work, 'config');
const projects = path.join(process.env.MECCHA_CONFIG_DIR, 'projects');

const electron = { app: { isPackaged: false, getPath: () => work, on() {} }, ipcMain: { handle() {}, on() {} }, net: {}, shell: {} };
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));
const cli = require('../main/cli.js');

// A stand-in for `meccha sessions list`: what it is asked, and what it finds.
const saved = new Map(); // folder under projects/ -> its sessions
let asked = [];
cli.cliJson = async (args) => {
  const at = args.indexOf('--cwd');
  asked.push(at < 0 ? 'all' : args[at + 1]);
  return { ok: true, data: structuredClone(at < 0 ? [...saved.values()].flat() : saved.get(args[at + 1].slice(1)) || []) };
};
const session = (dir, id, fields = {}) => ({ id, cwd: `/${dir}`, title: id, updated_at: '2026-12-01T10:00:00Z', message_count: 2, path: path.join(projects, dir, `${id}.jsonl`), ...fields });
const write = (dir, file) => {
  fs.mkdirSync(path.dirname(path.join(projects, dir, file)), { recursive: true });
  fs.writeFileSync(path.join(projects, dir, file), String(Math.random()));
};
for (const dir of ['a', 'b', 'c']) {
  write(dir, `${dir}1.jsonl`);
  saved.set(dir, [session(dir, `${dir}1`)]);
}

const { list, unwatch } = require('../main/sessions.js');
// The system tells of a written file a moment later.
const heard = () => new Promise((done) => setTimeout(done, 400));
after(() => {
  unwatch();
  fs.rmSync(work, { recursive: true, force: true });
});
beforeEach(() => { asked = []; });

let n;
test('the first time all are read, and then nothing while nobody writes', async () => {
  await heard();
  const first = await list();
  assert.deepEqual([first.ok, !!first.part, first.sessions.map((s) => s.id)], [true, false, ['a1', 'b1', 'c1']]);
  const second = await list({ since: first.n });
  assert.deepEqual([second.part, second.sessions, second.gone, asked], [true, [], [], ['all']]);
  n = second.n;
});

test('only the folder is read where something was said, and only that is told', async () => {
  saved.set('b', [session('b', 'b1'), session('b', 'b2')]);
  write('b', 'b2.jsonl');
  await heard();
  const res = await list({ since: n });
  assert.deepEqual([asked, res.part, res.sessions.map((s) => s.id), res.gone], [['/b'], true, ['b2'], []]);
  saved.set('b', [session('b', 'b2', { message_count: 4 })]);
  fs.rmSync(path.join(projects, 'b', 'b1.jsonl'));
  await heard();
  const next = await list({ since: res.n });
  assert.deepEqual([asked, next.sessions.map((s) => [s.id, s.message_count]), next.gone], [['/b', '/b'], [['b2', 4]], ['b1']]);
  n = next.n;
});

test('what a helper writes is in no list, and nothing is read for it', async () => {
  write('a', path.join('a1', 'agents', 'h1', 'transcript.jsonl'));
  await heard();
  const res = await list({ since: n });
  assert.deepEqual([asked, res.sessions], [[], []]);
  n = res.n;
});

test('a session that works is looked at again: its program may end without a word', async () => {
  saved.set('c', [session('c', 'c1', { working: true })]);
  write('c', 'c1.jsonl');
  await heard();
  const works = await list({ since: n });
  assert.deepEqual(works.sessions.map((s) => s.working), [true]);
  saved.set('c', [session('c', 'c1')]);
  const over = await list({ since: works.n });
  assert.deepEqual([asked, over.sessions.map((s) => s.working)], [['/c', '/c'], [undefined]]);
  n = over.n;
});

test('a folder nobody knew is a reason to read all, and a window that has another reading gets all', async () => {
  saved.set('d', [session('d', 'd1')]);
  write('d', 'd1.jsonl');
  await heard();
  const res = await list({ since: n });
  assert.deepEqual([asked, res.part, res.sessions.map((s) => s.id)], [['all'], true, ['d1']]);
  const other = await list({ since: n });
  assert.deepEqual([!!other.part, other.sessions.length], [false, 4]);
  const fresh = await list();
  assert.deepEqual([!!fresh.part, fresh.sessions.length], [false, 4]);
});

test('the window puts in what is other, and a folder where nothing changed keeps its list', async () => {
  const answers = [
    { ok: true, n: 1, sessions: [session('a', 'a1', { working: true }), session('a', 'a2'), session('b', 'b1')], names: [] },
    { ok: true, n: 2, part: true, sessions: [session('a', 'a2', { title: 'New name' }), session('c', 'c1')], gone: ['a1'], names: [] },
    { ok: true, n: 3, part: true, sessions: [], gone: ['c1'], names: [] },
  ];
  const since = [];
  globalThis.window = { addEventListener() {}, meccha: { initial: {}, sessionsList: async (asks) => { since.push(asks.since); return answers.shift(); } } };
  const page = await import('../renderer/js/sessions.js');
  const titles = (dir) => page.allSessionsIn(`/${dir}`).map((s) => s.title);
  await page.refreshSessions();
  assert.deepEqual([titles('a'), titles('b'), page.allSessionsIn('/a')[0].elsewhere], [['a1', 'a2'], ['b1'], true]);
  const untouched = page.allSessionsIn('/b');
  await page.refreshSessions();
  assert.deepEqual([titles('a'), titles('c'), page.findById('a1')], [['New name'], ['c1'], null]);
  assert.equal(page.allSessionsIn('/b'), untouched);
  await page.refreshSessions();
  assert.deepEqual([page.sessionFolders(), since], [['/a', '/b'], [null, 1, 2]]);
});
