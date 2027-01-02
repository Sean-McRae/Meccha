'use strict';

// Where the files lie that Meccha made: what the chat says of them, and what
// the disk says. Real folders; Electron is stood in for by the names it needs.

const { test, after } = require('node:test');
const assert = require('node:assert');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-made-')));
after(() => fs.rmSync(home, { recursive: true, force: true }));
process.env.MECCHA_CONFIG_DIR = path.join(home, 'config');
const noop = () => {};
const electron = { app: { isPackaged: false, getPath: () => home }, ipcMain: { handle: noop, on: noop }, protocol: {}, shell: {}, dialog: {}, nativeImage: {}, clipboard: {} };
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));
const made = require('../main/made.js');

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let folders = 0;
function folder() {
  const cwd = path.join(home, `work ${(folders += 1)}`);
  fs.mkdirSync(cwd);
  const put = (rel, text = rel) => {
    const file = path.join(cwd, rel);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
    return file;
  };
  return { cwd, put, names: (res) => res.files.map((f) => path.relative(cwd, f.path).replace(/\\/g, '/')).sort() };
}
/** Times of a disk are coarse: what lies between two moments is clearly between them. */
const moment = async () => { await wait(60); const at = Date.now(); await wait(60); return at; };

test('what came into being while Meccha worked is found, whoever wrote it', async () => {
  const { cwd, put, names } = folder();
  put('old.txt');
  put('docs/old.md');
  const from = await moment();
  put('docs/STATE.md');
  put('out/film.mp4');
  put('writeups/deep/report.md');
  put('node_modules/pack/index.js');
  put('.git/objects/ab');
  fs.appendFileSync(path.join(cwd, 'docs', 'old.md'), 'more');
  const to = await moment();
  put('docs/theirs.md');
  const res = await made.madeFiles({ cwd, spans: [[from, to]], named: [], kept: [] });
  assert.ok(res.ok && res.whole);
  assert.deepStrictEqual(names(res), ['docs/STATE.md', 'out/film.mp4', 'writeups/deep/report.md']);
  assert.ok(res.files.every((f) => f.kind === 'file' && f.size > 0 && f.born >= from && f.born <= to));
  // Two replies, and what the person did between them is not Meccha's.
  const later = await moment();
  put('docs/second.md');
  const both = await made.madeFiles({ cwd, spans: [[from, to], [later, Date.now() + 1000]] });
  assert.deepStrictEqual(names(both), ['docs/STATE.md', 'docs/second.md', 'out/film.mp4', 'writeups/deep/report.md']);
  // What a step changed is told of too, and what is gone is not.
  fs.unlinkSync(path.join(cwd, 'out', 'film.mp4'));
  const kept = await made.madeFiles({ cwd, spans: [[from, to]], kept: [path.join(cwd, 'docs', 'old.md'), path.join(cwd, 'out', 'film.mp4'), 'docs/STATE.md'] });
  assert.deepStrictEqual(names(kept), ['docs/STATE.md', 'docs/old.md', 'writeups/deep/report.md']);
  assert.deepStrictEqual((await made.madeFiles({ cwd, spans: [] })).files, []);
  assert.deepStrictEqual((await made.madeFiles({ cwd: path.join(cwd, 'nowhere'), spans: [[from, to]] })).files, []);
});

test('outside the folder a file counts that was named and made then', async () => {
  const { cwd } = folder();
  const other = folder();
  const before = other.put('before.pdf');
  const from = await moment();
  const film = other.put('my film.mp4');
  const res = await made.madeFiles({ cwd, spans: [[from, Date.now() + 1000]], named: [before, film, path.join(other.cwd, 'never.txt'), '\\\\server\\share\\a.txt', 5, null, '~/nothing.md'] });
  assert.deepStrictEqual(res.files.map((f) => f.path), [film]);
});

test('a new folder full of files is one row, a few files in one are not', async () => {
  const { cwd, put } = folder();
  const from = await moment();
  for (let i = 0; i < 45; i += 1) put(`package/part-${i % 3}/file-${i}.js`);
  put('site/index.html');
  put('site/style.css');
  const res = await made.madeFiles({ cwd, spans: [[from, Date.now() + 1000]] });
  const rows = res.files.map((f) => [path.relative(cwd, f.path).replace(/\\/g, '/'), f.kind, f.count]).sort();
  assert.deepStrictEqual(rows, [['package', 'folder', 45], ['site/index.html', 'file', undefined], ['site/style.css', 'file', undefined]]);
});

test('a name leads to its file: as it is written, or the one file that ends so', async () => {
  const { cwd, put } = folder();
  const state = put('project/docs/STATE.md');
  const top = put('notes.txt');
  const first = put('a/same.md');
  put('b/same.md');
  const at = async (name, known = []) => { const { found } = await made.findFiles({ cwd, names: [name], known }); return found[name] && found[name].path; };
  assert.strictEqual(await at('notes.txt'), top);
  assert.strictEqual(await at('./notes.txt'), top);
  assert.strictEqual(await at(top), top);
  assert.strictEqual(await at('docs/STATE.md'), state, 'named as seen from the folder it worked in');
  assert.strictEqual(await at('STATE.md'), state);
  assert.strictEqual(await at('docs/'), path.join(cwd, 'project', 'docs'));
  assert.strictEqual(await at('same.md'), null, 'two are called that, so neither is meant for sure');
  assert.strictEqual(await at('same.md', [first]), first, 'unless the chat made one of them');
  for (const name of ['nothing.md', 'TATE.md', '../nothing', '/nothing/there.md', '\\\\server\\share\\x.md', 'a\u0000b.md']) assert.strictEqual(await at(name), null, name);
  const { found } = await made.findFiles({ cwd, names: ['project'] });
  assert.strictEqual(found.project.kind, 'folder');
});

test('paths as a shell on Windows writes them', () => {
  const at = (p) => made.fromShell(p, 'win32');
  assert.deepStrictEqual([at('/c/Users/Robin/a.md'), at('/mnt/d/x.txt'), at('C:\\a.md'), at('docs/a.md'), at('/c')], ['C:\\Users\\Robin\\a.md', 'D:\\x.txt', 'C:\\a.md', 'docs/a.md', 'C:\\']);
  assert.strictEqual(at('/tmp/a.png'), path.join(os.tmpdir(), 'a.png'));
  assert.strictEqual(made.fromShell('/c/Users', 'linux'), '/c/Users');
});

test('what is in a file: words, or what can show it', async () => {
  const { put, cwd } = folder();
  const read = (file) => made.readMade({ path: file });
  const words = await read(put('a.md', '\ufeff# Größe\n'));
  assert.deepStrictEqual([words.show, words.text, words.cut, words.opens], ['text', '# Größe\n', false, true]);
  assert.strictEqual((await read(put('wide.txt', Buffer.from('\ufeffhello', 'utf16le')))).text, 'hello');
  assert.strictEqual((await read(put('empty.log', ''))).text, '');
  const long = await read(put('long.log', 'x'.repeat(500000)));
  assert.deepStrictEqual([long.cut, long.text.length, long.size], [true, 400000, 500000]);
  const program = await read(put('run.exe', Buffer.from([77, 90, 0, 1, 2])));
  assert.deepStrictEqual([program.show, program.opens], ['none', false]);
  const film = await read(put('film.mp4', 'x'));
  assert.ok(film.show === 'video' && /^meccha-media:\/\/file\/[\w-]{36}$/.test(film.url) && !film.url.includes('film'));
  assert.strictEqual((await read(path.join(cwd, 'film.mp4'))).url, film.url, 'the same film keeps its address');
  const paper = await read(put('paper.pdf', '%PDF-1.4'));
  assert.ok(paper.show === 'pdf' && paper.url.startsWith('meccha-media://file/'));
  assert.deepStrictEqual([(await read(put('a.png', 'x'))).show, (await read(put('a.wav', 'x'))).show, (await read(cwd)).show], ['image', 'audio', 'none']);
  for (const bad of ['a.md', '', null, path.join(cwd, 'gone.md')]) assert.strictEqual((await read(bad)).ok, false);
});

test('a film comes in the pieces the player asks for', () => {
  const at = (header) => made.rangeOf(header, 100);
  assert.deepStrictEqual([at(null), at('bytes=0-'), at('bytes=10-19'), at('bytes=90-500'), at('bytes=-5'), at('bytes=100-'), at('bytes=9-3')], [[0, 99], [0, 99], [10, 19], [90, 99], [95, 99], null, null]);
});

test('what the chat says: when Meccha worked, and which paths it spoke of', async () => {
  const m = await import('../renderer/js/made.js');
  const chat = {
    live: { tasks: [{ id: 'bg_1', command: 'render', status: 'completed', started_at: new Date(50000).toISOString(), ended_at: new Date(90000).toISOString() }] },
    messages: [{ role: 'user', text: 'C:\\mine.txt' }, { role: 'assistant', done: true, startedAt: 10000, endedAt: 20000, blocks: [] }, { role: 'assistant', done: false, startedAt: 30000, blocks: [] }, { role: 'assistant', done: true, blocks: [] }],
  };
  assert.deepStrictEqual(m.spansOf(chat, 40000), [[9000, 23000], [29000, 43000], [49000, 93000]]);
  assert.deepStrictEqual(m.pathsIn('Saved to C:\\Users\\Robin\\Videos\\demo.mp4. See "/home/robin/my notes/a b.md", ~/x/y.png:12 and https://example.com/a/b.html or src/a.ts'), ['/home/robin/my notes/a b.md', 'C:\\Users\\Robin\\Videos\\demo.mp4', '~/x/y.png']);
  const messages = [{ role: 'assistant', blocks: [{ type: 'text', text: 'In /a/one.md' }, { type: 'tool', input: { command: 'ffmpeg -i x "/b/two.mp4"', more: [{ to: '/b/three.png' }] }, result: 'wrote /c/four.csv' }] }, { role: 'user', text: '/no/five.md' }];
  assert.deepStrictEqual(m.namedIn(messages), ['/a/one.md', '/b/two.mp4', '/b/three.png', '/c/four.csv']);
  assert.ok(m.pathsIn('/'.repeat(200000)).length === 0 && m.pathsIn('a/'.repeat(100000)).length === 0, 'and it ends');
});

test('the list: by folder, and under a reply what is looked for first', async () => {
  const m = await import('../renderer/js/made.js');
  const file = (p, born, more = {}) => ({ path: p, kind: 'file', size: 1, at: born, born, ...more });
  const files = m.joinFiles([file('/w/a.ts', 15000), file('/w/out/film.mp4', 14000), file('/w/out/b.md', 60000), file('/w/old.ts', 15000), file('/w/pack', 12000, { kind: 'folder', count: 90 })], [{ key: '/w/old.ts', kind: 'changed' }], '/w');
  assert.deepStrictEqual(m.byFolder(files).map((g) => [g.dir, g.files.map((f) => f.name)]), [['out', ['b.md', 'film.mp4']], ['', ['a.ts', 'old.ts', 'pack']]]);
  assert.deepStrictEqual(m.filesOfReply(files, { done: true, startedAt: 10000, endedAt: 20000 }).map((f) => f.name), ['film.mp4', 'pack', 'a.ts']);
  assert.deepStrictEqual(m.filesOfReply(files, { done: false, startedAt: 10000 }), []);
  assert.deepStrictEqual(['a.MP4', 'b.pdf', 'c.csv', 'd.rs', 'Makefile'].map((p) => m.sortOf({ path: p, kind: 'file' })), ['film', 'document', 'table', 'code', 'other']);
});

test('which words may be a file', async () => {
  const { mayBeFile } = await import('../renderer/js/chat/file-names.js');
  for (const [text, name] of [['docs/STATE.md', 'docs/STATE.md'], ['src/a.ts:12:3', 'src/a.ts'], ['C:\\Users\\Robin', 'C:\\Users\\Robin'], ['~/notes', '~/notes'], ['my report.pdf', 'my report.pdf'], ['writeups/', 'writeups/'], ['package.json', 'package.json']]) assert.strictEqual(mayBeFile(text), name, text);
  for (const text of ['', 'npm test', 'a', 'https://example.com/a.md', 'git log --oneline', 'x = 1', 'foo()', '\\\\server\\share\\a.md', '--flag/x', 'a\nb/c', '1.5']) assert.strictEqual(mayBeFile(text), '', text);
});

test('a name in plain words is marked, a name in a link or an address is not', async () => {
  const { parse, toHtml, plainText } = await import('../renderer/js/chat/markdown.js');
  const marked = (text) => { const out = []; const walk = (nodes) => nodes.forEach((x) => typeof x !== 'string' && (x.t === 'file-name' ? out.push(x.c[0]) : x.t !== 'code-block' && walk(x.c || []))); walk(parse(text)); return out; };
  const report = 'writeups/reconfirmation-final-report-2027-01-02.md: full report incl. impact probes. docs/STATE.md: **open my_notes.txt** and C:\\Users\\Robin\\out.';
  assert.deepStrictEqual(marked(report), ['writeups/reconfirmation-final-report-2027-01-02.md', 'docs/STATE.md', 'my_notes.txt', 'C:\\Users\\Robin\\out']);
  assert.deepStrictEqual(marked('[see a.md](b.md) https://example.com/x.html and/or e.g. 3.5 v1.2.md5 foo.js.map (a.mp4)'), ['a.mp4']);
  assert.strictEqual(toHtml(parse('See docs/a.md.')), '<p dir="auto">See docs/a.md.</p>');
  assert.strictEqual(plainText('See docs/a.md now'), 'See docs/a.md now');
  const began = Date.now();
  parse(`${'a'.repeat(100000)} ${'a/'.repeat(50000)} ${'a.'.repeat(50000)}`);
  assert.ok(Date.now() - began < 2000, `it took ${Date.now() - began} ms`);
});
