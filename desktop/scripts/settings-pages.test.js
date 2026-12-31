'use strict';

// The settings that come out of the Meccha program: its facts as rows, and
// the session that is asked for them.

const test = require('node:test');
const assert = require('node:assert/strict');

const hear = { event: null, closed: null };
const calls = [];
let reply = () => {}; // what the session says to a command
const bridge = (name, result = { ok: true }) => async (p) => { calls.push([name, p]); if (name === 'liveCommand') setTimeout(() => reply(p), 1); return result; };
class Element {}
Object.assign(globalThis, { Element, HTMLInputElement: Element, HTMLElement: Element });
globalThis.window = {
  addEventListener() {},
  matchMedia: () => ({ matches: false, addEventListener() {} }),
  meccha: {
    initial: { platform: 'linux', prefs: {} },
    onLiveEvent: (cb) => { hear.event = cb; },
    onLiveClosed: (cb) => { hear.closed = cb; },
    liveCommand: bridge('liveCommand', { ok: true, run: 1, full: true }),
    liveClose: bridge('liveClose'),
    liveRefresh: bridge('liveRefresh'),
  },
};
const say = (chat, ...events) => hear.event({ chat, run: 1, events });
const asked = (name) => calls.filter(([n]) => n === name).map(([, p]) => p);

test('a command of the settings has a session of its own, that ends with the dialog', async () => {
  const { runLine, facts, folderTrust, endSession, chatsAnew } = await import('../renderer/js/settings/session.js');
  const { state } = await import('../renderer/js/state.js');
  state.activeWorkspace = '/a';
  reply = ({ chat, id }) => say(chat,
    { type: 'state', trust: 'restricted' },
    { type: 'output', id: 'of-another', markdown: 'not mine', done: true },
    { type: 'output', id, markdown: '', data: { kind: 'memory', items: [1] }, done: false },
    { type: 'output', id, markdown: 'Two ', done: false },
    { type: 'output', id, markdown: 'words\n', done: true, ok: true });
  const [one, two] = await Promise.all([runLine('/memory'), runLine('/config')]);
  assert.equal(one.ok, true);
  assert.equal(one.markdown, 'Two words');
  assert.deepEqual(facts(one, 'memory').items, [1]);
  assert.equal(facts(two, 'config'), null);
  assert.equal(folderTrust(), 'restricted');
  const [first, second] = asked('liveCommand');
  assert.equal(first.chat, second.chat, 'one session for both');
  assert.equal(first.cwd, '/a');
  assert.equal(state.chats[first.chat], undefined, 'it is no chat of the person');
  await chatsAnew();
  assert.equal(asked('liveRefresh')[0].except, first.chat, 'what it did can still be taken back');

  // Another folder is another session.
  state.activeWorkspace = '/b';
  await runLine('/memory');
  assert.equal(asked('liveClose')[0].chat, first.chat);
  assert.notEqual(asked('liveCommand')[2].chat, first.chat);

  // An installation goes on when the dialog is closed, then the session ends.
  let finish;
  reply = ({ chat, id }) => { finish = () => say(chat, { type: 'output', id, markdown: 'Installed', done: true, ok: true }); };
  const slow = runLine('/plugins add maps');
  await new Promise((r) => setTimeout(r, 10));
  endSession();
  assert.equal(asked('liveClose').length, 1);
  finish();
  assert.equal((await slow).markdown, 'Installed');
  assert.equal(asked('liveClose').length, 2);
});

test('a session that breaks down says so to whoever waits', async () => {
  const { runLine } = await import('../renderer/js/settings/session.js');
  reply = ({ chat }) => hear.closed({ chat, run: 1, why: 'crash', code: 3, error: null });
  const res = await runLine('/memory');
  assert.equal(res.ok, false);
  assert.match(res.error, /stopped unexpectedly/);
  assert.equal((await runLine('/rules', { inChat: true })).error, 'No chat is open.');
});

test('what is remembered stands in its sections, and the search keeps those that fit', async () => {
  const { memorySections } = await import('../renderer/js/settings/memory.js');
  const items = [
    { id: '1', section: 'You asked for', text: 'Short sentences', about: 'everywhere' },
    { id: '2', section: 'Noted while working', text: 'Dates are UTC', about: 'yesterday' },
    { id: '3', section: 'You asked for', text: 'Run the date tests', about: 'here' },
  ];
  assert.deepEqual(memorySections(items).map((s) => [s.title, s.rows.length]), [['You asked for', 2], ['Noted while working', 1]]);
  assert.deepEqual(memorySections(items, 'date').flatMap((s) => s.rows.map((r) => r.id)), ['2', '3']);
  assert.deepEqual(memorySections(items, 'zebra'), []);
});

test('the settings of the program show without those that have a page of their own', async () => {
  const { workSections } = await import('../renderer/js/settings/work.js');
  const set = (name, section) => ({ name, section, label: name, value: 'on', actions: [{ label: 'on', line: `/config set ${name} on` }, { label: 'More', line: `/${name}` }] });
  const sections = workSections([set('model', 'Model'), set('look-first', 'Work'), set('theme', 'Look'), set('something-new', 'Work'), set('prompt-polish', 'Input'), set('own-cursor', 'Computer')]);
  assert.deepEqual(sections.map((s) => [s.title, s.rows.map((r) => r.name)]), [['Work', ['look-first', 'something-new']], ['Writing', ['prompt-polish']]]);
  assert.deepEqual(sections[0].rows[0].options.map((o) => o.label), ['on']);
  assert.deepEqual(sections[0].rows[0].more.map((o) => o.line), ['/look-first']);
});

test('the computer page has its settings, or says that the program has none', async () => {
  const { computerSettings } = await import('../renderer/js/settings/computer.js');
  const set = (name, ...values) => ({ name, section: 'Computer', label: name, value: values[0], actions: values.map((v) => ({ label: v, line: `/config set ${name} ${v}` })) });
  const { cursor, mouse } = computerSettings([set('own-cursor', 'on', 'off'), set('shared-mouse', 'ask me', 'when I am idle', 'never')]);
  assert.deepEqual([cursor.value, mouse.options.length], ['on', 3]);
  const { autonomySetting } = await import('../renderer/js/autonomy.js');
  const { autonomy } = computerSettings([set('autonomy', 'Full autonomy', 'Ask me')]);
  assert.deepEqual([autonomySetting(autonomy).on, autonomySetting(autonomy).ask.line], [true, '/config set autonomy Ask me']);
  assert.equal(autonomySetting(null), null);
  assert.deepEqual(computerSettings([set('theme', 'auto')]), { autonomy: null, cursor: null, mouse: null, stay: null, limit: null });
});

test('a folder and its secrets read without commands, and without values', async () => {
  const { folderRows, leftOut, secretRows } = await import('../renderer/js/settings/security.js');
  const yours = (value) => leftOut({ facts: [{ name: 'your settings', value }] });
  assert.deepEqual([yours('all of it is yours'), leftOut({ facts: [] })], ['', '']);
  assert.match(yours('2 left out, not set by you in Meccha · /security settings'), /^2 entries in your own settings/);
  assert.deepEqual(folderRows({ facts: [{ name: 'this session', value: 'x' }, { name: 'secrets', value: '2 hidden from the model · /security secrets' }] }), [{ name: 'Secrets', detail: '2 hidden from the model' }]);
  assert.deepEqual(secretRows({ secrets: [{ name: 'A_KEY', source: '.env', hosts: [] }, { name: 'B_KEY', source: 'environment', hosts: ['api.example.com'] }] }).map((r) => r.detail), ['.env · you are asked for each host', 'environment · goes to api.example.com']);
});

test('events of the log read as words, also those nobody named yet', async () => {
  const { eventRow } = await import('../renderer/js/settings/security.js');
  const row = eventRow({ ts: '2026-03-02T09:41:00Z', kind: 'canary', subject: 'Bash', target: 'curl\n example.com', detail: '' });
  assert.equal(row.name, 'A bait secret was touched');
  assert.equal(row.tone, 'warn');
  assert.equal(row.detail, 'Bash · curl example.com');
  assert.equal(row.at, Date.parse('2026-03-02T09:41:00Z'));
  assert.equal(eventRow({ ts: 'never', kind: 'some-new-thing' }).name, 'Some new thing');
  assert.equal(eventRow({ ts: 'never', kind: 'some-new-thing' }).at, NaN);
});

test('the check-up says first what is wrong, and where to put it right', async () => {
  const { checkRows } = await import('../renderer/js/settings/checkup.js');
  const well = { server: { ok: true, address: 'https://models.example.com', models: 2 }, model: { name: 'sonata', listed: true }, chat: { ok: null }, tools: { ok: null }, connectors: { servers: [], count: 0 }, counts: { skills: 1, helpers: 2, instructions: 0 }, warnings: [] };
  assert.ok(checkRows(well).every((r) => r.ok));
  const rows = checkRows({ ...well, server: { ok: false, address: 'http://127.0.0.1:9', error: 'Connection refused (os error 10061)' }, connectors: { servers: [{ name: 'design', error: 'gone' }], count: 1 }, warnings: ['Restricted folder: its hooks are ignored'] });
  assert.deepEqual(rows.filter((r) => r.ok === false).map((r) => r.actions[0].label), ['Open Model', 'Open Connectors', 'Open Security']);
  assert.ok(rows.findIndex((r) => r.ok !== false) === 3);
});

test('hooks and plugins: rows, and one word on a command line', async () => {
  const { hookRows, oneWord } = await import('../renderer/js/settings/plugins.js');
  assert.deepEqual(hookRows({ Stop: [{ hooks: [{ command: 'npm test' }] }], PreToolUse: [{ matcher: 'Bash', hooks: [{ command: 'a' }, { command: 'b' }] }], Empty: [] }), [
    { when: 'When a reply is finished', commands: [{ command: 'npm test', only: '' }] },
    { when: 'Before a tool is used', commands: [{ command: 'a', only: 'Bash' }, { command: 'b', only: 'Bash' }] },
  ]);
  assert.deepEqual(hookRows(null), []);
  assert.equal(oneWord(' maps '), 'maps');
  assert.equal(oneWord('C:\\my plugins\\maps'), '"C:\\my plugins\\maps"');
});

test('the trusted folders are read out of the program’s table', () => {
  const Module = require('node:module');
  const load = Module._load;
  Module._load = (name, ...rest) => (name === 'electron' ? { app: { getPath: () => '', on() {} }, ipcMain: { handle() {}, on() {} }, net: {}, shell: {} } : load(name, ...rest));
  const { trustedFolders } = require('../main/security.js');
  Module._load = load;
  const home = require('node:path').resolve('/home/robin');
  const found = trustedFolders('  TRUSTED           FOLDER\n  2026-12-30 21:32  ~/code/atlas with space\n  2026-12-29 08:00  /srv/site\n', home);
  assert.equal(found.length, 2);
  assert.equal(found[0].folder, require('node:path').join(home, 'code/atlas with space'));
  assert.equal(found[0].at, '2026-12-30 21:32');
  assert.deepEqual(trustedFolders('  No trusted folders\n', home), []);
});
