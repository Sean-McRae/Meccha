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
const { onceArgs, joinDeltas } = require('../main/chat.js');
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

test('the sign of voice mode is there when the window is not in front, and takes only what it knows', () => {
  const { wanted, needed } = require('../main/sign.js');
  assert.strictEqual(wanted({ on: false, words: 'x' }), null);
  const shows = wanted({ on: true, state: 'hear', words: 'a'.repeat(999), levels: [0.5, 'x', NaN], more: 1 });
  assert.deepStrictEqual([shows.words.length, shows.levels, shows.voice, 'more' in shows], [300, [0.5], 0, false]);
  const win = (focused, minimized = false) => ({ isFocused: () => focused, isMinimized: () => minimized, isVisible: () => true });
  assert.deepStrictEqual([needed(shows, win(true)), needed(shows, win(false)), needed(shows, win(true, true)), needed(null, win(false)), needed(shows, null)], [false, true, true, false, false]);
});

test('a prompt is never an argument, and no value can become an option', () => {
  const args = onceArgs({ cwd: '--evil', sessionId: 'abc-1', mode: 'plan', model: '--dangerous', effort: 'high', prompt: '-x' });
  assert.deepStrictEqual(args.slice(5), ['--permission-mode=plan', '--model=--dangerous', '--effort=high', '--cwd=--evil', '--resume=abc-1']);
  assert.ok(!args.includes('-x'));
  assert.deepStrictEqual(onceArgs({ cwd: '/a', sessionId: '../x y', mode: 'root', effort: 'huge' }).slice(5), ['--cwd=/a']);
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
  assert.strictEqual(provider.autonomy(), 'ask');
  fs.writeFileSync(file, JSON.stringify({ computer: { autonomy: 'full' } }));
  assert.strictEqual(provider.autonomy(), 'full');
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
    assert.strictEqual(await ask('store:load'), '{"chats":{"a"', 'the page looks into it at the same time, and asks again');
    await new Promise((done) => setImmediate(done));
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

test('the chats are read once while the window is made, and one that is deleted stays so', async () => {
  const dir = path.join(work, 'early');
  fs.mkdirSync(dir);
  const text = '{"version":2,"workspaces":[{"path":"/a"}],"chats":{"a":{"id":"a"},"b":{"id":"b"}}}';
  fs.writeFileSync(path.join(dir, 'desktop-state.json'), text);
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
    const webContents = { isDestroyed: () => false, send: (_, said) => assert.fail(said.error) };
    ipc.setWindow({ isDestroyed: () => false, webContents });
    const ask = (channel, payload) => handlers[channel]({ sender: webContents, senderFrame: page }, payload);
    const own = require('../main/store.js');
    own.installStore();
    own.readPrefs(); // there is no file of preferences yet: it looks into this one
    assert.strictEqual(await ask('store:load'), text);
    await new Promise((done) => setImmediate(done));
    assert.deepStrictEqual(own.folders(), ['/a']);
    for (let i = 0; i < 2; i += 1) assert.deepStrictEqual(own.save({ base: '{"version":2}', ids: ['a'], chats: {} }), { ok: true, missing: [] });
    assert.deepStrictEqual(JSON.parse([...own.pieces()].join('')), { version: 2, chats: { a: { id: 'a' } } });
    assert.ok(own.flushNow());
  } finally {
    electron.app.getPath = before.getPath;
    electron.ipcMain.handle = before.handle;
    names.forEach((n, i) => { require.cache[n] = kept[i]; });
  }
});

test('a draft in the person’s editor comes back when it is saved, whatever the editor makes of it', async () => {
  const drafts = require('../main/drafts.js');
  const res = await drafts.edit({ text: 'First\nSecond\n' });
  assert.ok(res.ok);
  assert.deepStrictEqual(opened.at(-1), ['open', 'Message to Meccha.txt']);
  const file = path.join(work, 'drafts', res.id, 'Message to Meccha.txt');
  assert.strictEqual(drafts.readDraft(file), 'First\nSecond');
  // Saved as another file in its place, with a mark at the start and other line ends.
  fs.writeFileSync(`${file}.new`, '\ufeffFirst\r\nThird\r\n');
  fs.renameSync(`${file}.new`, file);
  assert.deepStrictEqual(drafts.done({ id: res.id }), { ok: true, text: 'First\nThird' });
  assert.ok(!fs.existsSync(path.dirname(file)));
  assert.deepStrictEqual(drafts.done({ id: res.id }), { ok: true, text: null });

  const left = path.join(work, 'drafts', 'left');
  fs.mkdirSync(left);
  drafts.clean();
  assert.ok(fs.existsSync(left));
  drafts.clean(Date.now() + 8 * 24 * 3600 * 1000);
  assert.ok(!fs.existsSync(left));
});

test('a command goes to the person’s terminal as it was typed, and never through a command line', () => {
  const { plan } = require('../main/terminal.js');
  const command = `vim "a b" & echo '$HOME' %PATH%`;
  let kept = '';
  const write = (text, ending) => { kept = text; return `/kept/run.${ending}`; };
  const here = { command, cwd: "/home/robin/it's here", write };
  const win = plan({ ...here, platform: 'win32', env: {}, exists: () => false });
  assert.ok(!win.args.join(' ').includes('vim') && win.env.MECCHA_TERMINAL_COMMAND === command);
  const bash = plan({ ...here, cwd: 'C:\\code', platform: 'win32', env: { ProgramFiles: 'C:\\Program Files' }, exists: (f) => /Git.bin.bash\.exe$/.test(f) });
  assert.match(bash.args.at(-1), /^"start "Meccha" ".*bash\.exe" -li "\/kept\/run\.sh""$/);
  assert.ok(kept.includes(`\n${command}\n`) && kept.includes("cd -- 'C:/code'"));
  const mac = plan({ ...here, platform: 'darwin', env: {} });
  assert.deepStrictEqual([mac.file, mac.args], ['/usr/bin/open', ['-a', 'Terminal', '/kept/run.command']]);
  assert.ok(kept.includes(`cd -- '/home/robin/it'\\''s here'`));
  const bin = path.resolve('/usr/bin');
  const linux = plan({ ...here, platform: 'linux', env: { PATH: bin }, exists: (f) => f === path.join(bin, 'gnome-terminal') });
  assert.deepStrictEqual(linux.args, ['--', '/kept/run.sh']);
  assert.ok(plan({ ...here, platform: 'linux', env: { PATH: bin }, exists: () => false }).error);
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

test('a picture comes as it is, and only a picture', async () => {
  const file = path.join(work, 'shot.png');
  fs.writeFileSync(file, 'the picture');
  fs.writeFileSync(path.join(work, 'key.txt'), 'a secret');
  const got = await files.picture({ path: file });
  assert.deepStrictEqual([got.ok, got.type, String(got.bytes)], [true, 'image/png', 'the picture']);
  for (const wrong of [path.join(work, 'key.txt'), 'shot.png', path.join(work, 'gone.png'), '\\\\server\\share\\a.png', null, 7]) assert.strictEqual((await files.picture({ path: wrong })).ok, false, String(wrong));
  let copied = null;
  electron.nativeImage.createFromBuffer = (bytes) => ({ isEmpty: () => String(bytes) !== 'the picture', bytes });
  assert.deepStrictEqual(await files.copyPicture({ path: file }, { writeImage: (image) => { copied = String(image.bytes); } }), { ok: true });
  assert.strictEqual(copied, 'the picture');
  assert.strictEqual((await files.copyPicture({ path: path.join(work, 'gone.png') }, {})).ok, false);
});

test('the text of a page comes only from the file the program wrote for it', async () => {
  const views = path.join(process.env.MECCHA_CONFIG_DIR, 'projects', 'a', 's.files', 'views');
  fs.mkdirSync(views, { recursive: true });
  const write = (file, value) => { fs.writeFileSync(file, typeof value === 'string' ? value : JSON.stringify(value)); return file; };
  const page = { url: 'https://example.org', title: 'x', parts: [{ text: 'a', taken: true }, { text: 'b' }, { text: 7 }, null] };
  assert.deepStrictEqual(await files.webPage({ path: write(path.join(views, 'web_1.json'), page) }), { ok: true, page: { parts: [{ text: 'a', taken: true }, { text: 'b', taken: false }] } });
  fs.mkdirSync(path.join(work, 'views'), { recursive: true });
  for (const wrong of [write(path.join(views, 'other.json'), page), write(path.join(work, 'views', 'web_2.json'), page), write(path.join(views, '..', 'web_3.json'), page), write(path.join(views, 'web_4.json'), 'no page'), path.join(views, 'web_9.json'), null]) {
    assert.strictEqual((await files.webPage({ path: wrong })).ok, false, String(wrong));
  }
});

test('of a saved session the pictures that are files are shown, and the rest stays here', () => {
  const { withoutPictures } = require('../main/sessions.js');
  const session = { messages: [{ content: [{ type: 'text', text: 'a' }, { type: 'image', data: 'AAAA', path: 'v.png', width: 2, height: 1, source: 'x' }, { type: 'image', data: 'BBBB' }] }, { content: 'text' }, null] };
  assert.deepStrictEqual(withoutPictures(session).messages[0].content, [{ type: 'text', text: 'a' }, { type: 'image', path: 'v.png', width: 2, height: 1 }]);
});

test('the real names of folders are waited for, but not on a drive that does not answer', async (t) => {
  const { learnNames } = require('../main/sessions.js');
  const real = fs.realpath.native;
  t.after(() => { fs.realpath.native = real; });
  const at = (name) => path.join(work, name);
  const calls = [];
  fs.realpath.native = (dir, done) => {
    calls.push(dir);
    if (!dir.includes('dead')) setTimeout(() => done(null, `${dir}-real`), 5);
  };
  let from = Date.now();
  await learnNames([at('one'), at('two'), at('three'), 'not/whole', null], 5000);
  assert.deepStrictEqual(calls, [at('one'), at('two'), at('three')]);
  assert.ok(Date.now() - from < 2000, 'over when all are known');
  from = Date.now();
  await learnNames([at('dead-1'), at('four')], 100);
  assert.ok(Date.now() - from < 2000);
  assert.ok(calls.includes(at('four')), 'the others are asked beside it');
  await learnNames([at('dead-1'), at('dead-2')], 20);
  await learnNames([at('dead-1'), at('dead-2'), at('dead-3')], 20);
  assert.strictEqual(calls.filter((dir) => dir.includes('dead')).length, 2, 'never more than two that hang, each asked once');
  await learnNames(undefined, 20);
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
