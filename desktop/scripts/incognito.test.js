'use strict';

// Incognito chats: their own folders for as long as they are open, nothing of
// them in the file with the chats, and no start without the folders. The
// program is stood in for; what it deletes itself is tested in
// tests/incognito_cli.rs.

const { test, after } = require('node:test');
const assert = require('node:assert');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-incognito-test-')));
for (const name of Object.keys(process.env)) if (/^(ANTHROPIC|OPENAI|MECCHA)_/.test(name)) delete process.env[name];
const dir = path.join(work, 'project');
for (const d of ['config', 'project', 'user', 'own', 'started']) fs.mkdirSync(path.join(work, d));
process.env.MECCHA_CONFIG_DIR = path.join(work, 'config');
fs.writeFileSync(path.join(work, 'config', 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: 'http://127.0.0.1:9', model: 'play', api_key: 'k-0001' } }));

const handlers = {};
const opened = [];
const electron = {
  app: { isPackaged: false, getPath: () => path.join(work, 'user'), on() {}, quit() {} },
  ipcMain: { handle: (channel, fn) => { handlers[channel] = fn; }, on() {} },
  shell: { openPath: async (file) => { opened.push(file); return ''; } },
  net: {}, dialog: {}, nativeImage: {}, screen: {}, session: {}, nativeTheme: {}, clipboard: {}, Menu: {}, BrowserWindow: class {},
};
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));

const ipc = require('../main/ipc.js');
const webContents = { isDestroyed: () => false, send() {} };
ipc.setWindow({ isDestroyed: () => false, webContents });
const ask = (channel, payload) => handlers[channel]({ sender: webContents, senderFrame: { url: pathToFileURL(ipc.PAGE).href } }, payload);
const chat = require('../main/chat.js');
const incognito = require('../main/incognito.js');
const drafts = require('../main/drafts.js');
chat.installChat();
require('../main/files.js').installFiles();
drafts.installDrafts();

const script = (name, text) => {
  const file = path.join(work, name);
  fs.writeFileSync(file, text);
  return { file: process.execPath, args: [file] };
};
// Owns a folder until its input ends, as `meccha __incognito` does.
const owner = script('owner.js', `
  const fs = require('node:fs'), path = require('node:path');
  const dir = fs.mkdtempSync(${JSON.stringify(path.join(work, 'own', 'o-'))});
  fs.mkdirSync(path.join(dir, 'temp'));
  console.log(JSON.stringify({ env: { MECCHA_INCOGNITO: path.basename(dir), MECCHA_CONFIG_DIR: dir, TMPDIR: path.join(dir, 'temp') } }));
  process.stdin.resume().on('end', () => fs.rmSync(dir, { recursive: true }));
`);
const broken = script('broken.js', 'console.log(JSON.stringify({ error: "The disk is full." }))');
// A session that says with which settings folder it was started, and runs until its input ends.
const session = script('session.js', `
  require('node:fs').writeFileSync(${JSON.stringify(path.join(work, 'started') + path.sep)} + process.pid, process.env.MECCHA_CONFIG_DIR);
  process.stdin.resume().on('end', () => process.exit(0));
`);
chat.useStandIn(session);

const started = () => fs.readdirSync(path.join(work, 'started')).map((name) => fs.readFileSync(path.join(work, 'started', name), 'utf8'));
const own = () => fs.readdirSync(path.join(work, 'own')).map((name) => path.join(work, 'own', name));
async function until(fn) {
  for (const end = Date.now() + 8000; Date.now() < end; await new Promise((r) => setTimeout(r, 20))) if (fn()) return;
  assert.fail(`waited in vain for ${fn}`);
}
const open = (id, extra = {}) => ask('live:open', { chat: id, cwd: dir, mode: 'default', incognito: true, ...extra });
after(async () => {
  chat.stopAll();
  await chat.settled();
});

test('without folders of its own nothing is started', async () => {
  incognito.useStandIn(broken);
  const res = await open('one');
  assert.match(res.error, /could not be started.*The disk is full.*Nothing was sent/);
  assert.deepStrictEqual(started(), []);
});

test('each has its own folders, until it is closed', async () => {
  incognito.useStandIn(owner);
  assert.ok((await open('one')).ok);
  assert.ok((await open('two')).ok);
  assert.ok((await open('kept', { incognito: false })).ok);
  await until(() => started().filter(Boolean).length === 3);
  assert.deepStrictEqual(started().sort(), [...own(), process.env.MECCHA_CONFIG_DIR].sort());

  // What belongs to it before it is sent lies there too.
  const picture = await ask('files:saveImage', { bytes: new Uint8Array([1, 2, 3]), type: 'image/png', incognito: 'one' });
  assert.ok(own().some((folder) => picture.path.startsWith(folder)), picture.path);
  const draft = await ask('draft:edit', { text: 'A long letter', incognito: 'one' });
  assert.ok(draft.ok && own().some((folder) => opened[0].startsWith(folder)), opened[0]);
  drafts.done({ id: draft.id });
  assert.deepStrictEqual(fs.readdirSync(path.join(work, 'user')), []);

  // Its process ends, as an idle one does: the chat goes on in the same place.
  const before = own().sort();
  await chat.closed('one');
  assert.ok((await open('one')).ok);
  assert.deepStrictEqual(own().sort(), before);

  // A question beside an incognito chat is never asked of an ordinary session.
  assert.ok((await open('one', { incognito: undefined, model: 'other' })).ok);
  assert.ok((await ask('live:forget', { chat: 'one' })).ok);
  await until(() => own().length === 1);
  await ask('live:forget', { chat: 'two' });
  await until(() => own().length === 0);
  assert.strictEqual(chat.running(), 1);
});

test('what was started ahead for one is not given to another', async () => {
  const some = started().length;
  const start = (id, secret) => ({ chat: id, cwd: dir, mode: 'default', incognito: secret });
  await ask('live:ahead', start('three', true));
  assert.ok((await ask('live:open', start('plain', false))).ok);
  assert.ok((await ask('live:open', start('four', true))).ok);
  await until(() => started().filter(Boolean).length === some + 3);
  assert.strictEqual(own().length, 2);
  await ask('live:forget', { chat: 'three' });
  await ask('live:forget', { chat: 'four' });
  await until(() => own().length === 0);
});

test('the file with the chats never hears of it', async () => {
  const store = await import('../renderer/js/state.js');
  Object.assign(store.state, store.migrate(null, dir));
  const kept = store.createChat({ title: 'Kept' });
  const secret = store.createChat({ incognito: true, draft: 'a secret' });
  store.setPlace(secret.id, { index: 1, offset: 2 });
  const text = JSON.stringify(store.changes());
  assert.ok(text.includes(kept.id) && !text.includes(secret.id) && !text.includes('a secret'), text);
  assert.strictEqual(store.incognitoHere(), secret.id);
  assert.strictEqual(store.currentChat(), secret, 'on screen it is as before');
});

test('a notice of the system says nothing of what it is about', async () => {
  const { noticeFor, noticeForAsk } = await import('../renderer/js/notify.js');
  const secret = { title: 'My illness', incognito: true };
  const said = [noticeFor(secret, { blocks: [{ type: 'text', text: 'The illness is' }] }), noticeForAsk(secret, { kind: 'question', questions: [{ question: 'Which illness?' }] })];
  assert.ok(!/illness/i.test(JSON.stringify(said)), JSON.stringify(said));
});
