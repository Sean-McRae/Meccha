'use strict';

// Parts of the main process that need no window. Electron is stood in for by
// the few names they touch while loading.

const { test, after } = require('node:test');
const assert = require('node:assert');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const work = fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-desktop-test-'));
after(() => fs.rmSync(work, { recursive: true, force: true }));
for (const name of Object.keys(process.env)) if (/^(ANTHROPIC|OPENAI|MECCHA)_/.test(name)) delete process.env[name];
process.env.MECCHA_CONFIG_DIR = path.join(work, 'config');

const opened = [];
const noop = () => {};
const electron = {
  app: { isPackaged: false, getPath: () => work },
  ipcMain: { handle: noop, on: noop },
  shell: { openPath: async (p) => { opened.push(['open', path.basename(p)]); return ''; }, showItemInFolder: (p) => opened.push(['show', path.basename(p)]) },
  net: {}, dialog: {}, nativeImage: {}, screen: {}, session: {}, nativeTheme: {}, clipboard: {}, Menu: {}, BrowserWindow: class {},
};
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));

const { score, best } = require('../main/fuzzy.js');
const { chatArgs, joinDeltas } = require('../main/chat.js');
const { COLORS } = require('../main/window.js');
const { isPage } = require('../main/ipc.js');
const provider = require('../main/provider.js');
const files = require('../main/files.js');
const store = require('../main/store.js');

test('the window has the colours of the page', () => {
  const css = fs.readFileSync(path.join(__dirname, '..', 'renderer', 'styles', 'tokens.css'), 'utf8');
  const values = (name) => [...css.matchAll(new RegExp(`${name}:\\s*(#[0-9a-f]{6})`, 'g'))].map((m) => m[1]);
  assert.deepStrictEqual([COLORS.light.background, COLORS.dark.background], values('--bg'));
  assert.deepStrictEqual([COLORS.light.symbols, COLORS.dark.symbols], values('--text-2'));
});

test('only the app page may call', () => {
  const { pathToFileURL } = require('node:url');
  const page = pathToFileURL(path.join(__dirname, '..', 'renderer', 'index.html')).href;
  assert.ok(isPage(page) && isPage(`${page}?playtest=1`));
  for (const url of ['', 'about:blank', 'https://example.com/index.html', `${page}.evil`, page.replace('index', 'other')]) assert.ok(!isPage(url), url);
});

test('a prompt is never an argument, and no value can become an option', () => {
  const args = chatArgs({ cwd: '--evil', sessionId: 'abc-1', permissionMode: 'plan', model: '--dangerous', effort: 'high', allowedTools: ['Bash(npm test)', '', 4], prompt: '-x' });
  assert.deepStrictEqual(args.slice(5), ['--permission-mode=plan', '--model=--dangerous', '--effort=high', '--allowed-tools=Bash(npm test)', '--cwd=--evil', '--resume=abc-1']);
  assert.ok(!args.includes('-x'));
  assert.deepStrictEqual(chatArgs({ cwd: '/a', sessionId: '../x y', permissionMode: 'root', effort: 'huge' }).slice(5), ['--cwd=/a']);
});

test('text of one frame travels as one event, in order', () => {
  const d = (type, key, text) => ({ type: 'stream_event', event: { delta: { type, [key]: text } } });
  const out = joinDeltas([d('thinking_delta', 'thinking', 'a'), d('text_delta', 'text', 'b'), d('text_delta', 'text', 'c'), { type: 'user' }, d('text_delta', 'text', 'd')]);
  assert.deepStrictEqual(out.map((e) => (e.event ? Object.values(e.event.delta)[1] : e.type)), ['a', 'bc', 'user', 'd']);
});

test('files: the name first, then the folders', () => {
  const all = ['src/dates.ts', 'src/update/index.ts', 'tests/dates.test.ts', 'docs/import-dates.md', 'src/dashboard/tests.ts', 'README.md'].map((rel) => ({ rel, kind: 'file' }));
  const find = (q) => best(all, q, 10).map((f) => f.rel);
  assert.strictEqual(find('dates.ts')[0], 'src/dates.ts');
  assert.deepStrictEqual(find('dates').slice(0, 3).sort(), ['docs/import-dates.md', 'src/dates.ts', 'tests/dates.test.ts']);
  assert.strictEqual(find('src/up')[0], 'src/update/index.ts');
  assert.strictEqual(find('src\\up')[0], 'src/update/index.ts');
  assert.deepStrictEqual(find('zzz'), []);
  assert.strictEqual(find('')[0], 'README.md');
  assert.strictEqual(score('a.ts', 'b'), -1);
  const many = Array.from({ length: 60000 }, (_, i) => ({ rel: `pkg${i % 300}/lib/module-${i}.ts`, kind: 'file' }));
  // The best of three: how long it takes, not what else the machine does.
  const times = [1, 2, 3].map(() => {
    const started = performance.now();
    best(many, 'mod599', 30);
    return performance.now() - started;
  });
  assert.ok(Math.min(...times) < 400, `${times.map(Math.round)} ms`);
});

test('search leaves out what git ignores', async () => {
  const dir = path.join(work, 'repo');
  fs.mkdirSync(path.join(dir, 'src'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'built'));
  for (const f of ['src/a b.js', 'src/ü.js', 'built/a.js', 'new.js']) fs.writeFileSync(path.join(dir, f), '');
  fs.writeFileSync(path.join(dir, '.gitignore'), 'built/\n');
  execFileSync('git', ['init', '-q', dir]);
  execFileSync('git', ['-C', dir, 'add', 'src']);
  const res = await files.searchFiles({ cwd: dir, query: '', limit: 50 });
  assert.deepStrictEqual(res.files.map((f) => f.rel).sort(), ['.gitignore', 'new.js', 'src/', 'src/a b.js', 'src/ü.js']);
  assert.strictEqual((await files.searchFiles({ cwd: path.join(dir, 'gone') })).ok, false);
});

test('opening never runs anything', async () => {
  for (const name of ['a.pdf', 'b.md', 'run.exe', 'run.bat', 'x.PS1', 'x.js', 'x.py', 'x.lnk', 'x.docm', 'noext', 'a.pdf.cmd']) fs.writeFileSync(path.join(work, name), '');
  for (const name of ['a.pdf', 'b.md', 'run.exe', 'run.bat', 'x.PS1', 'x.js', 'x.py', 'x.lnk', 'x.docm', 'noext', 'a.pdf.cmd']) await files.openFile({ path: path.join(work, name) });
  assert.deepStrictEqual(opened.filter(([how]) => how === 'open').map(([, f]) => f), ['a.pdf', 'b.md']);
  assert.strictEqual(opened.length, 11);
  assert.strictEqual((await files.openFile({ path: path.join(work, 'missing.pdf') })).ok, false);
});

test('the saved file is put together from what changed', async () => {
  const update = { base: JSON.stringify({ version: 2, workspaces: [{ path: '/a' }], prefs: { theme: 'dark' } }), ids: ['a', 'b'], chats: { a: '{"id":"a"}' } };
  assert.deepStrictEqual(store.save(update).missing, ['b']);
  store.save({ ...update, chats: { b: '{"id":"b"}' } });
  assert.deepStrictEqual(JSON.parse([...store.pieces()].join('')).chats, { a: { id: 'a' }, b: { id: 'b' } });
  store.save({ base: '{}', ids: ['b'], chats: {} });
  assert.deepStrictEqual(JSON.parse([...store.pieces()].join('')), { chats: { b: { id: 'b' } } });
  assert.ok(store.flushNow());
  assert.deepStrictEqual(JSON.parse(fs.readFileSync(path.join(work, 'desktop-state.json'), 'utf8')), { chats: { b: { id: 'b' } } });
  assert.strictEqual(store.readPrefs().theme, undefined);
});

test('the key stays in the main process', async () => {
  const file = path.join(work, 'config', 'config.json');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  assert.strictEqual(provider.isConfigured(), false, 'nothing saved, nothing exported');
  const write = (p) => fs.writeFileSync(file, JSON.stringify({ provider: p }));
  write({ protocol: 'openai', base_url: 'http://127.0.0.1:9/v1/', model: 'm', api_key: 'very-secret' });
  const got = provider.get();
  assert.ok(got.ok && got.hasKey && got.configured);
  assert.ok(!JSON.stringify(got).includes('very-secret'));
  // An exported key goes to its own vendor only.
  process.env.OPENAI_API_KEY = 'exported';
  write({ protocol: 'openai', base_url: 'http://127.0.0.1:9/v1', model: 'm' });
  assert.strictEqual(provider.resolve().key, '');
  write({ protocol: 'openai', base_url: 'https://api.openai.com/v1', model: 'm' });
  assert.strictEqual(provider.resolve().key, 'exported');
  delete process.env.OPENAI_API_KEY;
  fs.writeFileSync(file, '{ broken');
  assert.match(provider.get().error, /damaged/);
});

test('models: both protocols, and errors in plain words', async () => {
  const file = path.join(work, 'config', 'config.json');
  const ask = async (p, reply, draft) => {
    fs.writeFileSync(file, JSON.stringify({ provider: { model: 'm', ...p } }));
    let call;
    const res = await provider.models(draft, { fetch: async (url, opts) => { call = { url, ...opts }; return reply(); } });
    return { res, call };
  };
  const ok = (body) => () => new Response(JSON.stringify(body));
  let { res, call } = await ask({ protocol: 'openai', base_url: 'http://h:1/v1', api_key: 'k' }, ok({ data: [{ id: 'a' }, { id: 'a' }, { id: 'b' }] }));
  assert.deepStrictEqual(res, { ok: true, current: 'm', models: [{ id: 'a' }, { id: 'b' }] });
  assert.strictEqual(call.url, 'http://h:1/v1/models');
  assert.strictEqual(call.headers.Authorization, 'Bearer k');
  assert.strictEqual(call.redirect, 'error');
  ({ res, call } = await ask({ protocol: 'anthropic', base_url: 'http://h:1', api_key: 'k' }, ok({ data: [{ id: 'c' }] })));
  assert.strictEqual(call.url, 'http://h:1/v1/models');
  assert.strictEqual(call.headers['x-api-key'], 'k');
  ({ res, call } = await ask({ protocol: 'anthropic', base_url: 'http://h:1', api_key: 'k', auth: 'none' }, () => new Response('{}', { status: 401 })));
  assert.ok(!call.headers['x-api-key']);
  assert.match(res.error, /^The key was refused/);
  ({ res } = await ask({ protocol: 'openai', base_url: 'http://localhost:1' }, () => { throw new Error('net::ERR_CONNECTION_REFUSED'); }));
  assert.match(res.error, /Nothing is running at http:\/\/localhost:1\./);
  ({ res } = await ask({ protocol: 'openai', base_url: 'http://localhost:1' }, () => new Response('<html>')));
  assert.match(res.error, /^The address does not fit/);
  // An unsaved draft is asked at its own address, and nothing is written.
  ({ res, call } = await ask({ protocol: 'openai', base_url: 'http://h:1/v1', api_key: 'k' }, ok({ data: [] }), { baseUrl: 'http://other:2/v1' }));
  assert.strictEqual(call.url, 'http://other:2/v1/models');
  assert.ok(!('Authorization' in call.headers), 'the saved key stays with its server');
  assert.strictEqual(JSON.parse(fs.readFileSync(file, 'utf8')).provider.base_url, 'http://h:1/v1');
});

test('a draft uses the saved key only at the very same origin', () => {
  const file = path.join(work, 'config', 'config.json');
  const saved = { protocol: 'openai', base_url: 'https://h.example.com/v1', model: 'm', small_model: 's', api_key: 'secret' };
  fs.writeFileSync(file, JSON.stringify({ provider: saved }));
  const key = (draft) => provider.resolveDraft(draft).key;
  assert.strictEqual(key({ model: 'other' }), 'secret');
  assert.strictEqual(key({ baseUrl: 'https://h.example.com/api/v1/' }), 'secret');
  assert.strictEqual(key({ baseUrl: 'https://H.example.com:443/v1' }), 'secret');
  for (const baseUrl of ['http://h.example.com/v1', 'https://h.example.com:8443/v1', 'https://h.example.com.evil.test/v1', 'https://evil.test/https://h.example.com/v1', 'https://h.example.com@evil.test/v1', 'https://sub.h.example.com/v1']) {
    assert.strictEqual(key({ baseUrl }), '', baseUrl);
    assert.strictEqual(key({ baseUrl, apiKey: 'typed' }), 'typed');
  }
  assert.strictEqual(key({ auth: 'none' }), '');
  assert.strictEqual(key({ apiKey: '' }), '');
  process.env.DRAFT_TEST_KEY = 'from-env';
  assert.strictEqual(key({ baseUrl: 'https://evil.test', apiKeyEnv: 'DRAFT_TEST_KEY' }), 'from-env');
  assert.strictEqual(key({ apiKeyEnv: 'DRAFT_TEST_NONE' }), '', 'an empty variable is not made up for by the saved key');
  delete process.env.DRAFT_TEST_KEY;
  assert.strictEqual(provider.resolveDraft({ baseUrl: 'https://new.example.com' }).model, 'default');
  assert.throws(() => provider.resolveDraft({ baseUrl: 'ftp://x' }), /starts with http/);
  assert.throws(() => provider.resolveDraft({ apiKey: 'a b' }), /space/);
});

test('people are called by a name, machines by none', () => {
  const { displayName } = require('../main/person.js');
  const names = { robin: 'Robin', 'robin.example': 'Robin', 'Robin Example': 'Robin', 'MARIE-CLAIRE': 'Marie', DeShawn: 'DeShawn', 'søren': 'Søren' };
  for (const [account, name] of Object.entries(names)) assert.strictEqual(displayName(account), name);
  for (const account of ['', null, 'Administrator', 'user', 'root', 'WDAGUtilityAccount1', 'build-7', 'pc$', 'u123456', 'x', 'desktop-9f3a']) assert.strictEqual(displayName(account), '', String(account));
});

test('voice says where the sound goes', () => {
  const { soundGoesTo } = require('../main/voice.js');
  const file = path.join(work, 'config', 'config.json');
  const write = (config) => fs.writeFileSync(file, typeof config === 'string' ? config : JSON.stringify(config));
  write({ voice: { microphone: 'x' } });
  assert.strictEqual(soundGoesTo(), '');
  write({ voice: { server: { url: 'https://user:pass@speech.example.com:8443/v1?key=secret', model: 'w' } } });
  assert.strictEqual(soundGoesTo(), 'speech.example.com:8443', 'the host alone');
  write('{ damaged');
  assert.strictEqual(soundGoesTo(), '');
  fs.rmSync(file);
  assert.strictEqual(soundGoesTo(), '');
});

test('the sandbox is there when the system has a way', async () => {
  const { find } = require('../main/sandbox.js');
  const linux = (lsm, works) => find({ platform: 'linux', read: () => { if (lsm === null) throw new Error('no'); return lsm; }, runs: async () => works });
  assert.strictEqual(await find({ platform: 'win32' }), false);
  assert.strictEqual(await find({ platform: 'darwin', exists: () => true }), true);
  assert.strictEqual(await linux('capability,landlock,yama\n', false), true);
  assert.strictEqual(await linux('capability,yama', true), true);
  assert.strictEqual(await linux('capability,yama', false), false);
  assert.strictEqual(await linux(null, false), null);
});

test('chats that cannot be read are set aside, and the person hears where', async () => {
  const dir = path.join(work, 'damaged');
  fs.mkdirSync(dir);
  const file = path.join(dir, 'desktop-state.json');
  fs.writeFileSync(file, '{"chats":{"a"');
  fs.writeFileSync(path.join(dir, 'desktop-prefs.json'), '{"theme":"dark"}');
  // A store of its own, with a memory of its own.
  const handlers = {};
  const before = { getPath: electron.app.getPath, handle: electron.ipcMain.handle };
  const names = ['store.js', 'ipc.js'].map((n) => require.resolve(`../main/${n}`));
  const kept = names.map((n) => require.cache[n]);
  electron.app.getPath = () => dir;
  electron.ipcMain.handle = (channel, fn) => { handlers[channel] = fn; };
  for (const n of names) delete require.cache[n];
  try {
    const ipc = require('../main/ipc.js');
    const page = { url: require('node:url').pathToFileURL(ipc.PAGE).href };
    const webContents = {};
    ipc.setWindow({ isDestroyed: () => false, webContents });
    const ask = (channel, payload) => handlers[channel]({ sender: webContents, senderFrame: page }, payload);
    require('../main/store.js').installStore();
    assert.deepStrictEqual(JSON.parse(await ask('store:load')), { version: 2, prefs: { theme: 'dark' } });
    const aside = await ask('store:aside');
    assert.match(path.basename(aside), /^desktop-state\.unreadable-\d+\.json$/);
    assert.strictEqual(fs.readFileSync(aside, 'utf8'), '{"chats":{"a"');
    assert.strictEqual(await ask('store:aside'), '', 'said once');
  } finally {
    electron.app.getPath = before.getPath;
    electron.ipcMain.handle = before.handle;
    names.forEach((n, i) => { require.cache[n] = kept[i]; });
  }
});

test('on macOS replies are counted on the icon, without a bar', () => {
  const ipc = require('../main/ipc.js');
  const { setBusy } = require('../main/notify.js');
  const bars = [];
  const badges = [];
  const real = Object.getOwnPropertyDescriptor(process, 'platform');
  ipc.setWindow({ isDestroyed: () => false, setProgressBar: (value) => bars.push(value) });
  electron.app.dock = { setBadge: (value) => badges.push(value) };
  try {
    for (const platform of ['darwin', 'win32']) {
      Object.defineProperty(process, 'platform', { ...real, value: platform });
      setBusy({ running: 2 });
      setBusy({ running: 0 });
    }
  } finally {
    Object.defineProperty(process, 'platform', real);
    delete electron.app.dock;
    ipc.setWindow(null);
  }
  assert.deepStrictEqual(badges, ['2', '']);
  assert.deepStrictEqual(bars, [2, -1], 'only where the system draws it without the icon');
});

test('a picture has its preview when the system never answers', { skip: process.platform === 'linux' }, async () => {
  const file = path.join(work, 'photo.png');
  fs.writeFileSync(file, 'a picture');
  const image = { isEmpty: () => false, getSize: () => ({ width: 10, height: 10 }), toDataURL: () => 'data:image/png;base64,AA' };
  let asked = 0;
  electron.nativeImage.createThumbnailFromPath = () => { asked += 1; return new Promise(() => {}); };
  electron.nativeImage.createFromPath = () => image;
  assert.deepStrictEqual(await files.thumbnail({ path: file, size: 64 }), { ok: true, dataUrl: image.toDataURL() });
  assert.deepStrictEqual(await files.thumbnail({ path: file, size: 96 }), { ok: true, dataUrl: image.toDataURL() });
  assert.strictEqual(asked, 1, 'and it is not waited for again');
});
