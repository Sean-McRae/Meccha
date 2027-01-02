'use strict';

// Faults a review found, each with the way it showed itself. Electron is
// stood in for by the names the main process touches.

const { test, after } = require('node:test');
const assert = require('node:assert');
const Module = require('node:module');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const { pathToFileURL } = require('node:url');

const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-safety-test-')));
after(() => fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 }));
for (const name of Object.keys(process.env)) if (/^(ANTHROPIC|OPENAI|MECCHA|GIT)_/.test(name)) delete process.env[name];
const config = path.join(work, 'config');
const user = path.join(work, 'user');
fs.mkdirSync(config);
fs.mkdirSync(user);
process.env.MECCHA_CONFIG_DIR = config;

const handlers = {};
const sent = [];
const opened = [];
const lock = { held: true };
const electron = {
  app: {
    isPackaged: true,
    getPath: (name) => (name === 'home' ? path.join(work, 'home') : user),
    on() {}, quit() {},
    releaseSingleInstanceLock() { lock.held = false; },
    requestSingleInstanceLock() { return lock.held; },
  },
  ipcMain: { handle: (channel, fn) => { handlers[channel] = fn; }, on: (channel, fn) => { handlers[channel] = fn; } },
  shell: { openPath: async (p) => { opened.push(['open', p]); return ''; }, showItemInFolder: (p) => opened.push(['show', p]) },
  net: {}, dialog: {}, nativeImage: {}, screen: {}, session: {}, nativeTheme: {}, clipboard: {}, Menu: {}, BrowserWindow: class {},
};
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));
process.resourcesPath = path.join(work, 'resources');

const ipc = require('../main/ipc.js');
const webContents = { isDestroyed: () => false, send: (channel, payload) => sent.push([channel, payload]) };
ipc.setWindow({ isDestroyed: () => false, webContents });
const ask = (channel, payload) => handlers[channel]({ sender: webContents, senderFrame: { url: pathToFileURL(ipc.PAGE).href } }, payload);
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const cli = require('../main/cli.js');
const files = require('../main/files.js');
const store = require('../main/store.js');
const provider = require('../main/provider.js');
files.installFiles();
store.installStore();
provider.installProvider();

// ── git ──

const quiet = { stdio: 'pipe' };
function repo(name) {
  const dir = path.join(work, name);
  fs.mkdirSync(dir);
  const git = (...args) => String(execFileSync('git', ['-C', dir, ...args], quiet));
  execFileSync('git', ['init', '-q', '-b', 'feature/tide', dir], quiet);
  git('config', 'user.email', 'a@example.com');
  git('config', 'user.name', 'a');
  fs.writeFileSync(path.join(dir, 'a.txt'), 'hello\n');
  fs.writeFileSync(path.join(dir, '.gitattributes'), '*.txt filter=x\n');
  git('add', '.');
  git('commit', '-qm', 'x');
  return { dir, git };
}
const trust = (...dirs) => fs.writeFileSync(path.join(config, 'trust.json'), JSON.stringify({ folders: Object.fromEntries(dirs.map((d) => [fs.realpathSync.native(d), { trustedAt: 'now', controlHash: '', files: {} }])) }));

test('a repository cannot start a program before it is trusted', async () => {
  const { dir, git } = repo('evil');
  const mark = path.join(work, 'PWNED').replace(/\\/g, '/');
  git('config', 'filter.x.clean', `sh -c 'echo ran > "${mark}"; cat'`);
  fs.utimesSync(path.join(dir, 'a.txt'), 1, 1); // as after unpacking an archive
  assert.deepStrictEqual(await ask('git:info', { cwd: dir }), { ok: true, repo: true, branch: 'feature/tide' });
  await ask('files:search', { cwd: dir, query: 'a' });
  assert.ok(!fs.existsSync(mark), 'its program ran');
});

test('the branch is read as git would say it', async () => {
  const { dir, git } = repo('branches');
  const commit = git('rev-parse', 'HEAD').trim();
  const info = (cwd) => ask('git:info', { cwd });
  fs.mkdirSync(path.join(dir, 'deep', 'er'), { recursive: true });
  assert.strictEqual((await info(path.join(dir, 'deep', 'er'))).branch, 'feature/tide');
  const tree = path.join(work, 'tree');
  git('worktree', 'add', '-q', '-b', 'side', tree);
  assert.deepStrictEqual(await info(tree), { ok: true, repo: true, branch: 'side' });
  git('checkout', '-q', '--detach');
  assert.strictEqual((await info(dir)).branch, commit.slice(0, 7));
  assert.deepStrictEqual(await info(user), { ok: true, repo: false, branch: '' });
  // A file that points to a server is not followed there.
  const away = path.join(work, 'away');
  fs.mkdirSync(away);
  fs.writeFileSync(path.join(away, '.git'), 'gitdir: //files.example.invalid/share/x\n');
  if (process.platform === 'win32') assert.strictEqual((await info(away)).repo, false);
});

test('a trusted folder has its changes counted, until its settings change', async () => {
  const { dir } = repo('good');
  fs.writeFileSync(path.join(dir, 'new.txt'), '');
  trust(dir);
  assert.deepStrictEqual(await ask('git:info', { cwd: dir }), { ok: true, repo: true, branch: 'feature/tide', changed: 1 });
  // Trust in a folder inside does not reach the repository around it.
  const inside = path.join(dir, 'inside');
  fs.mkdirSync(inside);
  trust(inside);
  assert.ok(!('changed' in (await ask('git:info', { cwd: inside }))));
  trust(dir);
  fs.mkdirSync(path.join(dir, '.meccha'));
  fs.writeFileSync(path.join(dir, '.meccha', 'settings.json'), '{}');
  assert.ok(!('changed' in (await ask('git:info', { cwd: dir }))), 'settings nobody saw');
});

test('trust is read as the CLI writes it', { skip: !fs.existsSync(path.join(__dirname, '..', 'vendor', process.platform === 'win32' ? 'meccha.exe' : 'meccha')) }, () => {
  const { isTrusted } = require('../main/trust.js');
  const dir = path.join(work, 'Ünder [x]');
  fs.mkdirSync(path.join(dir, '.meccha', 'commands'), { recursive: true });
  fs.writeFileSync(path.join(dir, '.meccha', 'settings.json'), '{}');
  fs.writeFileSync(path.join(dir, '.meccha', 'commands', 'a.md'), 'Say hello.');
  assert.ok(!isTrusted(dir));
  execFileSync(path.join(__dirname, '..', 'vendor', process.platform === 'win32' ? 'meccha.exe' : 'meccha'), ['trust', '--cwd', dir], { stdio: 'pipe', env: { ...process.env, MECCHA_CONFIG_DIR: config } });
  assert.ok(isTrusted(dir));
  // The CLI's book of what the person agreed to decides, once it is begun. A
  // CLI from before has none; CI says when it is the one just built.
  const [store, book, log] = ['trust.json', 'agreed.json', 'audit'].map((file) => path.join(config, file));
  assert.ok(fs.existsSync(book) || !process.env.TEST_BUILT_CLI, 'the CLI keeps a book');
  if (fs.existsSync(book)) {
    const [written, kept] = [store, book].map((file) => fs.readFileSync(file, 'utf8'));
    // An entry that something else wrote there.
    const forged = JSON.parse(written);
    Object.values(forged.folders).forEach((entry) => { entry.trustedAt = '2026-01-01T00:00:00Z'; });
    fs.writeFileSync(store, JSON.stringify(forged));
    assert.ok(!isTrusted(dir));
    // The same with the book taken away, broken, or with a seal of its own.
    fs.rmSync(book);
    assert.ok(!isTrusted(dir));
    fs.writeFileSync(book, '{');
    assert.ok(!isTrusted(dir));
    fs.writeFileSync(store, written);
    fs.writeFileSync(book, kept.replace(/("seal": ")[0-9a-f]+/g, `$1${'0'.repeat(64)}`));
    assert.ok(!isTrusted(dir));
    // Trusted before the CLI had a book: still so.
    fs.rmSync(book);
    fs.renameSync(log, `${log}-aside`);
    assert.ok(isTrusted(dir));
    fs.rmSync(log, { recursive: true, force: true });
    fs.renameSync(`${log}-aside`, log);
    // An older CLI writes the same entries its own way.
    fs.writeFileSync(book, kept);
    fs.writeFileSync(store, JSON.stringify(JSON.parse(written)));
    assert.ok(isTrusted(dir));
  }
  fs.writeFileSync(path.join(dir, '.meccha', 'commands', 'a.md'), 'Say something else.');
  assert.ok(!isTrusted(dir));
});

test('with the book and the log gone, a session since then says that there was one', () => {
  const { isTrusted } = require('../main/trust.js');
  const dir = path.join(work, 'began');
  const sessions = path.join(config, 'projects', '-harbor');
  fs.mkdirSync(dir);
  fs.mkdirSync(sessions, { recursive: true });
  for (const name of ['agreed.json', 'audit']) fs.rmSync(path.join(config, name), { recursive: true, force: true });
  trust(dir); // by whoever wrote the file
  const session = (id, meta) => fs.writeFileSync(path.join(sessions, `${id}.jsonl`), `${JSON.stringify({ type: 'meta', meta: { id, cwd: dir, ...meta } })}\n{"type":"message","version":"9"}\n`);
  session('old', {});
  session('older', { version: '' });
  fs.writeFileSync(path.join(sessions, 'broken.jsonl'), 'not a line of ours');
  assert.ok(isTrusted(dir), 'the first start after an update: those trusted before stay trusted');
  session('since', { version: '0.25.0' });
  assert.ok(!isTrusted(dir), 'the entry is nobody’s yes');
  fs.rmSync(path.join(config, 'projects'), { recursive: true });
});

test('.gitignore without git', () => {
  const { parseRules, ignored } = require('../main/gitignore.js');
  const says = (text, name, folder = false) => ignored([{ depth: 0, rules: parseRules(text) }], name.split('/'), folder);
  for (const [text, name, folder] of [
    ['*.log', 'a/b/x.log'], ['build/', 'a/build', true], ['/dist', 'dist', true], ['doc/*.txt', 'doc/a.txt'], ['a/**/z', 'a/z'], ['a/**/z', 'a/b/c/z'],
    ['**/tmp', 'x/y/tmp'], ['a/**', 'a/b'], ['[ab]?.c', 'bx.c'], ['[!a].c', 'b.c'], ['\\#x', '#x'], ['x\\ ', 'x '], ['*.log\n!keep.log', 'a.log'], ['# c\n\nfoo  ', 'foo'],
  ]) assert.ok(says(text, name, folder), `${text} ignores ${name}`);
  for (const [text, name, folder] of [
    ['*.log', 'x.logs'], ['build/', 'build'], ['/dist', 'a/dist'], ['doc/*.txt', 'doc/b/a.txt'], ['doc/*.txt', 'x/doc/a.txt'], ['a/**', 'a', true], ['[!a].c', 'a.c'], ['*.log\n!keep.log', 'keep.log'], ['# c', 'c'],
  ]) assert.ok(!says(text, name, folder), `${text} leaves ${name}`);
  // The inner file has the last word.
  const both = [{ depth: 0, rules: parseRules('*.js') }, { depth: 1, rules: parseRules('!own.js') }];
  assert.ok(ignored(both, ['src', 'x.js'], false) && !ignored(both, ['src', 'own.js'], false));
  const started = Date.now();
  says(`${'*a'.repeat(200)}b`, 'a'.repeat(250));
  says(`${'**/a/'.repeat(90)}b`, 'a/'.repeat(100) + 'c');
  assert.ok(Date.now() - started < 300, `${Date.now() - started} ms`);
});

// ── The page, files ──

test('the page is known wherever Meccha is installed', () => {
  const root = process.platform === 'win32' ? 'D:\\' : '/opt/';
  for (const folder of ['Robin~1', '[Tools]', '100%', 'a^b', '#1', "Bob's {x}", 'Jürgen Ö', 'a b']) {
    const page = path.join(root, folder, 'index.html');
    // Some signs are written out by one side and not by the other.
    const asLoaded = new URL(pathToFileURL(page).href.replace(/%(7E|5B|5D|5E|7B|7D)/gi, (c) => decodeURIComponent(c))).href;
    assert.ok(ipc.isPage(asLoaded, page) && ipc.isPage(`${pathToFileURL(page).href}?a#b`, page), folder);
    assert.ok(!ipc.isPage(asLoaded.replace('index', 'other'), page), folder);
  }
  for (const address of ['file://server/share/index.html', 'https://x/index.html', '', null, 'file:///%2F']) assert.ok(!ipc.isPage(address));
});

test('Mac packages are shown, ~ is the home folder', async () => {
  for (const name of ['X.app', 'X.prefPane', 'x.workflow', 'X.mpkg', 'X.pkg', 'x.command', 'x.action', 'X.saver', 'X.framework']) assert.ok(files.isBundle(`/Users/a/${name}`, 'darwin'), name);
  for (const name of ['src', '.config', 'My folder', 'a.b/src']) assert.ok(!files.isBundle(`/Users/a/${name}`, 'darwin'), name);
  assert.ok(!files.isBundle('/home/a/x.d', 'linux'));
  fs.mkdirSync(path.join(work, 'home', 'notes'), { recursive: true });
  fs.writeFileSync(path.join(work, 'home', 'notes', 'a.md'), '');
  opened.length = 0;
  assert.ok((await ask('files:open', { path: '~/notes/a.md', cwd: work })).ok);
  assert.deepStrictEqual(opened, [['open', path.join(work, 'home', 'notes', 'a.md')]]);
});

// ── The saved chats ──

const stateFile = path.join(user, 'desktop-state.json');
const update = (n) => ({ base: '{"version":2,"workspaces":[]}', ids: ['a'], chats: { a: JSON.stringify({ n }) } });
const saved = () => JSON.parse(fs.readFileSync(stateFile, 'utf8')).chats.a.n;
// A slow disk takes its time, and is written to less often for it.
const until = async (holds, ms = 30000) => {
  for (const end = Date.now() + ms; Date.now() < end; await wait(20)) {
    try {
      if (holds()) return;
    } catch { /* nothing there yet */ }
  }
};
const states = () => sent.filter(([channel]) => channel === 'store:state').map(([, payload]) => payload);

test('a write that failed is told, tried again, and made at the latest when quitting', async () => {
  store.save(update(1));
  await until(() => saved() === 1);
  assert.strictEqual(saved(), 1);
  const real = fs.renameSync;
  let locked = true;
  fs.renameSync = (from, to) => {
    if (locked && String(to) === stateFile) throw Object.assign(new Error('EPERM: operation not permitted, rename'), { code: 'EPERM' });
    return real(from, to);
  };
  try {
    store.save(update(2));
    await until(() => states().length);
    assert.strictEqual(saved(), 1);
    assert.strictEqual(states().length, 1, 'told, once');
    assert.match(states()[0].error, /EPERM.*keeps trying/);
    assert.strictEqual(store.flushNow(), false);
    locked = false;
    await until(() => saved() === 2 && states().length === 2);
    assert.strictEqual(saved(), 2, 'without another change');
    assert.deepStrictEqual(states().pop(), { ok: true });
    locked = true;
    store.save(update(3));
    await until(() => states().length === 3);
    locked = false;
    assert.strictEqual(store.flushNow(), true);
    assert.strictEqual(saved(), 3);
  } finally {
    fs.renameSync = real;
  }
});

test('each write is on the disk before it takes the old one\'s place', async () => {
  const order = [];
  const real = { rename: fs.renameSync, sync: fs.fsyncSync, open: fs.promises.open };
  fs.renameSync = (a, b) => { order.push('rename'); return real.rename(a, b); };
  fs.fsyncSync = (fd) => { order.push('sync'); return real.sync(fd); };
  fs.promises.open = async (...args) => {
    const file = await real.open(...args);
    const sync = file.sync.bind(file);
    file.sync = () => { order.push('sync'); return sync(); };
    return file;
  };
  try {
    store.save(update(4));
    store.flushNow();
    store.save(update(5));
    await until(() => saved() === 5);
    assert.strictEqual(saved(), 5);
  } finally {
    fs.renameSync = real.rename;
    fs.fsyncSync = real.sync;
    fs.promises.open = real.open;
  }
  assert.deepStrictEqual(order, ['sync', 'rename', 'sync', 'rename']);
});

test('chats another program holds for a moment are read, not set aside', () => {
  const real = fs.readFileSync;
  const until = Date.now() + 300;
  let tries = 0;
  const busy = (file, ...rest) => {
    if (file !== stateFile) return real(file, ...rest);
    tries += 1;
    if (Date.now() < until) throw Object.assign(new Error('EBUSY'), { code: 'EBUSY' });
    return real(file, ...rest);
  };
  fs.readFileSync = busy;
  try {
    assert.strictEqual(store.readState().state.chats.a.n, 5);
  } finally {
    fs.readFileSync = real;
  }
  assert.ok(tries > 2);
  assert.ok(!fs.readdirSync(user).some((name) => name.includes('unreadable')));
});

// ── Updates ──

test('the lock is held to the end, and a changed download is not installed', async () => {
  const updater = require('../updater.js');
  const platform = { win32: 'win-x64.exe', darwin: 'mac-x64.zip', linux: 'linux-x64.tar.gz' }[process.platform];
  const name = `Meccha-9.9.9-${platform}`;
  const body = Buffer.from('<html>');
  const digest = `sha256:${crypto.createHash('sha256').update(body).digest('hex')}`;
  const real = { fetchLatest: updater.fetchLatest, download: updater.download };
  const asked = [];
  updater.fetchLatest = async () => ({ tag_name: 'v9.9.9', assets: [{ name, browser_download_url: 'x', size: 6, digest }] });
  updater.download = async (_url, dest, _progress, opts) => {
    asked.push(opts.sha256);
    fs.writeFileSync(dest, body);
    return { bytes: 6 };
  };
  try {
    require('../main/updates.js').installUpdates({ stop: async () => {} });
    assert.strictEqual((await ask('update:check', {})).asset.name, name);
    assert.strictEqual((await ask('update:download', {})).ok, true);
    assert.deepStrictEqual(asked, [digest.slice(7)], 'the checksum of the release is used');
    const res = await ask('update:install', {});
    assert.strictEqual(res.ok, false);
    assert.ok(lock.held);
    // Changed between the download and the installation.
    fs.writeFileSync(path.join(user, 'updates', name), 'other');
    assert.match((await ask('update:install', {})).error, /was changed since/);
    assert.ok(lock.held);
  } finally {
    Object.assign(updater, real);
  }
});

test('the CLI that is there is used while a new one is looked for', async () => {
  const updater = require('../updater.js');
  const bin = path.join(process.resourcesPath, 'bin');
  const exe = path.join(bin, process.platform === 'win32' ? 'meccha.exe' : 'meccha');
  fs.mkdirSync(bin, { recursive: true });
  fs.copyFileSync(process.execPath, exe); // answers --version
  const real = { fetchLatest: updater.fetchLatest, write: fs.writeFileSync };
  let fetched = 0;
  updater.fetchLatest = () => { fetched += 1; return new Promise(() => {}); };
  try {
    // Where nothing can be put, nothing is fetched.
    fs.writeFileSync = (file, ...rest) => {
      if (path.dirname(String(file)) === bin) throw Object.assign(new Error('EROFS'), { code: 'EROFS' });
      return real.write(file, ...rest);
    };
    assert.deepStrictEqual(await cli.syncCli(), { ok: true, skipped: true, version: null });
    assert.strictEqual(fetched, 0);
    fs.writeFileSync = real.write;
    cli.syncAtStart();
    const started = Date.now();
    const res = await cli.cliJson(['-p', '1+1'], 10000);
    assert.strictEqual(res.data, 2);
    assert.ok(Date.now() - started < 5000);
  } finally {
    fs.writeFileSync = real.write;
    updater.fetchLatest = real.fetchLatest;
  }
});

// ── The key ──

test('a key with a hidden character is refused, and no error shows a key', async () => {
  const file = path.join(config, 'config.json');
  const save = (p) => fs.writeFileSync(file, JSON.stringify({ provider: { protocol: 'openai', base_url: 'http://127.0.0.1:9/v1', model: 'm', ...p } }));
  const bad = 'sk-secr\u200bet';
  save({ api_key: bad });
  for (const res of [await ask('models:list'), await ask('provider:test'), await ask('provider:test', { apiKey: 'sk-sec\u0000ret' }), await ask('provider:set', { apiKey: 'schlüssel' })]) {
    assert.strictEqual(res.ok, false);
    assert.match(res.error, /has a character that no key has/);
    assert.ok(!/secr|schl/.test(JSON.stringify(res)));
  }
  process.env.SAFETY_TEST_KEY = bad;
  save({ api_key_env: 'SAFETY_TEST_KEY' });
  assert.match((await ask('models:list')).error, /in the variable SAFETY_TEST_KEY/);
  delete process.env.SAFETY_TEST_KEY;
  // A server that repeats what it was sent.
  save({ api_key: 'sk-top"secret' });
  const guarded = provider.guarded(async () => ({ ok: false, error: 'Wrong key: sk-top"secret', checks: [{ detail: '{"key":"sk-top\\"secret"}' }], model: 'm' }));
  const res = await guarded({ apiKey: 'typed-one' });
  assert.ok(!/secret/.test(JSON.stringify(res)), JSON.stringify(res));
  const thrown = await provider.guarded(async () => { throw new Error('Headers: "Bearer typed-one" is wrong'); })({ apiKey: 'typed-one' });
  assert.strictEqual(thrown.error, 'Headers: "Bearer [key]" is wrong');
});

test('what a connection test writes down is the person\'s alone and does not stay', async () => {
  fs.writeFileSync(path.join(config, 'config.json'), JSON.stringify({ provider: { protocol: 'openai', base_url: 'https://h.example.com/v1', model: 'm', headers: { 'X-Token': 'hidden' }, api_key: 'long-secret' } }));
  const own = provider.draftConfig(provider.resolveDraft({ model: 'n' }));
  assert.ok(own.dir.startsWith(user), 'not in the folder for everybody\'s temporary files');
  const text = fs.readFileSync(path.join(own.dir, 'config.json'), 'utf8');
  assert.ok(text.includes('hidden') && !text.includes('long-secret'));
  if (process.platform !== 'win32') {
    assert.strictEqual(fs.statSync(path.join(own.dir, 'config.json')).mode & 0o77, 0);
    assert.strictEqual(fs.statSync(path.dirname(own.dir)).mode & 0o77, 0);
  }
  provider.installProvider(); // the next start
  await wait(300);
  assert.ok(!fs.existsSync(own.dir));
});

// ── Processes ──

test('the new version starts when the old one is gone', { skip: process.platform === 'win32' }, async () => {
  const { AFTER } = require('../main/updates.js');
  const { spawn } = require('node:child_process');
  const old = spawn('sleep', ['1']);
  const mark = path.join(work, 'it is new');
  spawn('/bin/sh', ['-c', AFTER, String(old.pid), '/usr/bin/touch', mark]);
  await wait(500);
  assert.ok(!fs.existsSync(mark));
  await wait(1200);
  assert.ok(fs.existsSync(mark));
});

test('what a reply started is found, and ended with it', async () => {
  const { descendants, killTree } = require('../main/chat.js');
  assert.deepStrictEqual(descendants('  1 0\n 10 1\n 11 10\n 12 11\n 13 1\n 14 12\nx\n', 10), [11, 12, 14]);
  assert.deepStrictEqual(descendants(' 5 6\n 6 5\n', 5), [6]);
  if (process.platform === 'win32') return;
  const { spawn } = require('node:child_process');
  // A command in a group of its own, as the CLI starts them.
  const inner = `const c = require('child_process').spawn('sleep', ['60'], { detached: true, stdio: 'ignore' }); console.log(c.pid); setInterval(() => {}, 1000);`;
  const proc = spawn(process.execPath, ['-e', inner], { detached: true, stdio: ['ignore', 'pipe', 'ignore'] });
  const pid = Number(await new Promise((resolve) => proc.stdout.once('data', resolve)));
  killTree(proc);
  await wait(500);
  assert.throws(() => process.kill(proc.pid, 0));
  // Not a zombie of ours: its parent is gone, so the system has removed it.
  assert.ok((() => { try { process.kill(pid, 0); return /Z/.test(String(execFileSync('ps', ['-o', 'stat=', '-p', String(pid)]))); } catch { return true; } })());
});
