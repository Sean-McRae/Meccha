'use strict';

// Live sessions in the main process, against the stand-in (fake-live.js) and
// a scripted model. Electron is stood in for by the names main/ touches.

const { test, before, after } = require('node:test');
const assert = require('node:assert');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'meccha-live-test-')));
for (const name of Object.keys(process.env)) if (/^(ANTHROPIC|OPENAI|MECCHA)_/.test(name)) delete process.env[name];
const config = path.join(work, 'config');
const dir = path.join(work, 'project');
for (const d of [config, dir, path.join(work, 'user')]) fs.mkdirSync(d);
process.env.MECCHA_CONFIG_DIR = config;
process.env.MECCHA_BIN = process.execPath; // answers `live --help` with a help of its own

const handlers = {};
const sent = [];
const electron = {
  app: { isPackaged: false, getPath: () => path.join(work, 'user'), on() {}, quit() {} },
  ipcMain: { handle: (channel, fn) => { handlers[channel] = fn; }, on() {} },
  shell: {}, net: {}, dialog: {}, nativeImage: {}, screen: {}, session: {}, nativeTheme: {}, clipboard: {}, Menu: {}, BrowserWindow: class {},
};
const load = Module._load;
Module._load = (name, ...rest) => (name === 'electron' ? electron : load(name, ...rest));

const ipc = require('../main/ipc.js');
const webContents = { isDestroyed: () => false, send: (channel, payload) => sent.push([channel, payload]) };
ipc.setWindow({ isDestroyed: () => false, webContents });
const frame = { url: pathToFileURL(ipc.PAGE).href };
const ask = async (channel, payload) => handlers[channel]({ sender: webContents, senderFrame: frame }, payload);
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Every line that goes to a program: [process id, line].
const lines = [];
const processes = require('node:child_process');
const { spawn } = processes;
processes.spawn = (...args) => {
  const proc = spawn(...args);
  if (proc.stdin) {
    const { write } = proc.stdin;
    proc.stdin.write = function (chunk, ...rest) {
      for (const line of String(chunk).split('\n').filter(Boolean)) lines.push([proc.pid, line]);
      return write.call(this, chunk, ...rest);
    };
  }
  return proc;
};
const live = require('../main/chat.js');
const { startModelServer } = require('../main/playtest-server.js');
const fake = { file: process.execPath, args: [path.join(__dirname, 'fake-live.js')] };
live.installChat();
require('../main/voice.js').installVoice();

let model;
let script = () => null;
before(async () => {
  model = await startModelServer((request) => script(request));
  fs.writeFileSync(path.join(config, 'config.json'), JSON.stringify({ provider: { protocol: 'anthropic', base_url: model.url, model: 'play-large', api_key: 'k-0001' } }));
  live.useStandIn(fake);
});
after(async () => {
  live.stopAll();
  await live.settled();
  model.close();
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
});

const events = (chat, type) => sent.filter(([channel, p]) => channel === 'live:event' && p.chat === chat).flatMap(([, p]) => p.events.map((e) => ({ ...e, run: p.run }))).filter((e) => !type || e.type === type);
const closed = (chat) => sent.filter(([channel, p]) => channel === 'live:closed' && p.chat === chat).map(([, p]) => p);
async function until(fn, ms = 8000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const value = fn();
    if (value) return value;
    await wait(20);
  }
  return assert.fail(`waited in vain for ${fn}`);
}
let count = 0;
const say = (chat, words, extra = {}) => ask('live:send', { chat, id: `m${(count += 1)}`, text: words, cwd: dir, mode: 'default', ...extra });

test('one process holds a chat, and each chat has its own', async () => {
  script = ({ ask: words }) => [{ text: `Said: ${words}` }];
  const first = await say('one', 'hello');
  assert.ok(first.ok && first.full);
  await until(() => events('one', 'result').length === 1);
  const second = await say('one', 'again');
  assert.strictEqual(second.run, first.run);
  await until(() => events('one', 'result').length === 2);
  assert.strictEqual(events('one', 'ready').length, 1);
  assert.deepStrictEqual(events('one', 'result').map((r) => r.result), ['Said: hello', 'Said: again']);
  const other = await say('two', 'hi');
  assert.notStrictEqual(other.run, first.run);
  await until(() => events('two', 'result').length === 1);
});

test('full autonomy is said to a session before its first message, and again when it starts anew', async () => {
  await say('alone', 'hello', { autonomy: 'full' });
  await until(() => events('alone', 'result').length === 1);
  const lines = events('alone');
  const at = lines.findIndex((e) => e.type === 'state' && e.autonomy === 'full');
  assert.ok(at >= 0 && at < lines.findIndex((e) => e.type === 'turn'));
  assert.ok((await ask('live:set', { chat: 'alone', autonomy: 'everything' })).ok); // no such thing: nothing is told
  assert.ok((await ask('live:set', { chat: 'alone', autonomy: null })).ok);
  await until(() => events('alone', 'state').at(-1).autonomy === 'ask');
  assert.ok(!events('one', 'state').some((e) => e.autonomy), 'the other chats hear nothing of it');
});

test('two messages at once start one process', async () => {
  const [a, b] = await Promise.all([say('both', 'a'), say('both', 'b')]);
  assert.strictEqual(a.run, b.run);
  await until(() => events('both', 'result').length >= 1);
});

test('only the process that asked is answered, once, with what it offered', async () => {
  script = ({ results }) => (results.length ? [{ text: `Then: ${results[0].trim()}` }] : [{ tool: 'Bash', input: { command: 'echo yes-it-ran' } }]);
  const { run } = await say('asks', 'go');
  const question = await until(() => events('asks', 'ask')[0]);
  assert.strictEqual(question.input.command, 'echo yes-it-ran');
  const good = { chat: 'asks', run, id: question.id, choice: 'allow' };
  assert.strictEqual(live.working() >= 1, true);
  for (const bad of [{ run: run - 1 }, { chat: 'one' }, { id: 'a99' }, { choice: 'yes' }, { choice: undefined }]) assert.ok((await ask('live:answer', { ...good, ...bad })).error, JSON.stringify(bad));
  assert.strictEqual(events('asks', 'ask_closed').length, 0);
  assert.ok((await ask('live:answer', good)).ok);
  assert.match((await ask('live:answer', good)).error, /no longer open/);
  const { result } = await until(() => events('asks', 'result')[0]);
  assert.strictEqual(result, 'Then: yes-it-ran\n\nExit code: 0');
});

test('full autonomy settles the question that is open, and the chosen mode stays', async () => {
  script = ({ results }) => (results.length ? [{ text: 'Done.' }] : [{ tool: 'Bash', input: { command: 'echo there' } }]);
  await say('settles', 'go', { autonomy: 'ask' });
  assert.strictEqual((await until(() => events('settles', 'ask')[0])).autonomy, 'runs');
  assert.ok((await ask('live:set', { chat: 'settles', autonomy: 'full' })).ok);
  await until(() => events('settles', 'result').length === 1);
  assert.strictEqual(events('settles', 'ask_closed')[0].why, 'autonomy');
  assert.deepStrictEqual([events('settles', 'state').at(-1).mode, events('settles', 'state').at(-1).autonomy], ['default', 'full']);
});

test('questions: every one answered, from the options or in own words', async () => {
  const questions = [{ header: 'Boat', question: 'Which boat?', multi: false, options: [{ label: 'Red' }, { label: 'Blue' }] }, { header: 'Day', question: 'When?', multi: true, options: [{ label: 'Mon' }, { label: 'Tue' }] }];
  script = ({ results }) => (results.length ? [{ text: results[0] }] : [{ tool: 'AskUserQuestion', input: { questions } }]);
  const { run } = await say('questions', 'go');
  const { id } = await until(() => events('questions', 'ask')[0]);
  const reply = (answers) => ask('live:answer', { chat: 'questions', run, id, answers });
  assert.match((await reply([{ labels: ['Red'] }])).error, /every/);
  assert.match((await reply([{ labels: ['Green'] }, { labels: ['Mon'] }])).error, /every/);
  assert.match((await reply([{ labels: ['Red', 'Blue'] }, { labels: ['Mon'] }])).error, /one/);
  assert.ok((await reply([{ labels: [], other: 'The old one' }, { labels: ['Mon', 'Tue'] }])).ok);
  const { result } = await until(() => events('questions', 'result')[0]);
  assert.strictEqual(result, 'User answers:\nBoat — Which boat?\nAnswer: The old one\nDay — When?\nAnswer: Mon, Tue');
});

test('a question may be closed without an answer', async () => {
  script = ({ results }) => (results.length ? [{ text: results[0] }] : [{ tool: 'AskUserQuestion', input: { questions: [{ question: 'Which?', options: [{ label: 'Red' }], other: false }] } }]);
  const { run } = await say('dismiss', 'go');
  const { id } = await until(() => events('dismiss', 'ask')[0]);
  assert.match((await ask('live:answer', { chat: 'dismiss', run, id, answers: [{ labels: [], other: 'Mine' }] })).error, /not offered/);
  assert.ok((await ask('live:answer', { chat: 'dismiss', run, id, choice: 'deny' })).ok);
  await until(() => events('dismiss', 'result').length);
});

test('after a stop messages wait, and do not keep the session busy', async () => {
  script = ({ ask: words }) => (words === 'go' ? [{ text: 'word '.repeat(200), pace: 30 }] : [{ text: words }]);
  await say('held', 'go');
  await until(() => events('held', 'stream_event').length);
  await say('held', 'later', { when: 'next' });
  await until(() => events('held', 'queue').length);
  await ask('live:interrupt', { chat: 'held' });
  await until(() => events('held', 'result').length);
  await wait(150);
  assert.strictEqual(events('held', 'turn').length, 1);
  live.closeIdle(Date.now() + 60 * 60000);
  assert.strictEqual((await until(() => closed('held')[0])).why, 'idle');
});

test('a message goes into the running reply, another waits, one is taken back', async () => {
  script = ({ ask: words, results }) => (words === 'start' && !results.length ? [{ tool: 'Bash', input: { command: 'node -e "setTimeout(()=>{},700)"' } }] : [{ text: `Said: ${words}` }]);
  await say('steer', 'start', { mode: 'bypassPermissions' });
  await until(() => events('steer', 'assistant').length);
  await ask('live:send', { chat: 'steer', id: 'now1', text: 'and this', cwd: dir, when: 'now' });
  await ask('live:send', { chat: 'steer', id: 'next1', text: 'later', cwd: dir, when: 'next' });
  await ask('live:send', { chat: 'steer', id: 'next2', text: 'never', cwd: dir, when: 'next' });
  await ask('live:unqueue', { chat: 'steer', id: 'next2' });
  await until(() => events('steer', 'result').length === 2);
  assert.deepStrictEqual(events('steer', 'steered').map((e) => e.id), ['now1']);
  assert.deepStrictEqual(events('steer', 'result').map((e) => e.result), ['Said: and this', 'Said: later']);
  assert.ok(!JSON.stringify(model.requests).includes('never'));
});

test('what waits is given back in one go, and what was taken in is not', async () => {
  script = ({ ask: words, results }) => (words === 'start' && !results.length ? [{ tool: 'Bash', input: { command: 'node -e "setTimeout(()=>{},500)"' } }] : [{ text: `${words} `.repeat(30), pace: 30 }]);
  await say('back', 'start', { mode: 'bypassPermissions' });
  await until(() => events('back', 'assistant').length);
  await ask('live:send', { chat: 'back', id: 'in', text: 'in', cwd: dir, when: 'now' });
  await until(() => events('back', 'steered').length);
  ask('live:send', { chat: 'back', id: 'b1', text: 'one', cwd: dir, when: 'next' });
  await ask('live:send', { chat: 'back', id: 'b2', text: 'two', cwd: dir, when: 'next' });
  assert.deepStrictEqual(await ask('live:takeBack', { chat: 'back', ids: ['in', 'b2', 'b1'] }), { ok: true, free: ['b2', 'b1'], taken: ['in'] });
  await ask('live:send', { chat: 'back', id: 'b1', text: 'one', cwd: dir, when: 'next' });
  assert.deepStrictEqual((await ask('live:takeBack', { chat: 'back', ids: ['b1'] })).free, ['b1']);
  await until(() => events('back', 'result').length);
  await wait(150);
  assert.strictEqual(events('back', 'turn').length, 1);
  assert.ok((await ask('live:takeBack', { chat: 'nobody', ids: ['x'] })).error);
});

test('stop ends the turn and what it ran; the process stays', async () => {
  fs.writeFileSync(path.join(dir, 'beat.js'), "setInterval(() => require('fs').appendFileSync('beat.txt', '.'), 50); setTimeout(() => process.exit(), 30000);");
  const beats = () => (fs.existsSync(path.join(dir, 'beat.txt')) ? fs.statSync(path.join(dir, 'beat.txt')).size : 0);
  script = ({ ask: words, results }) => (words === 'start' && !results.length ? [{ tool: 'Bash', input: { command: 'node beat.js' } }] : [{ text: 'ok' }]);
  const { run } = await say('stop', 'start', { mode: 'bypassPermissions' });
  await until(() => beats() > 2);
  assert.ok((await ask('live:interrupt', { chat: 'stop' })).ok);
  await until(() => events('stop', 'result').some((r) => r.subtype === 'interrupted'));
  await wait(300);
  const now = beats();
  await wait(300);
  assert.strictEqual(beats(), now);
  assert.strictEqual((await say('stop', 'go on')).run, run);
  await until(() => events('stop', 'result').length === 2);
});

test('after a crash the next message goes on with the session', async () => {
  script = ({ ask: words }) => (words === 'crash' ? [{ text: 'Half of' }, { crash: 7 }] : [{ text: `Said: ${words}` }]);
  const { run } = await say('crash', 'crash');
  const end = await until(() => closed('crash')[0]);
  assert.deepStrictEqual([end.why, end.code, end.run], ['crash', 7, run]);
  const sessionId = events('crash', 'ready')[0].session_id;
  const again = await say('crash', 'are you there', { sessionId });
  assert.notStrictEqual(again.run, run);
  await until(() => events('crash', 'result').length === 1);
  assert.strictEqual(events('crash', 'ready')[1].session_id, sessionId);
});

test('commands answer, run in the shell, and ask for a key', async () => {
  const command = (id, line) => ask('live:command', { chat: 'commands', id, line, cwd: dir, mode: 'default' });
  assert.match((await command('c0', 'memory')).error, /not a command/);
  assert.ok((await command('c1', '/memory')).ok);
  await command('c2', '!echo from the shell');
  await command('c3', '/key');
  const key = await until(() => events('commands', 'ask')[0]);
  assert.deepStrictEqual([key.kind, key.secret], ['input', true]);
  const type = (text) => ask('live:answer', { chat: 'commands', run: key.run, id: key.id, text });
  assert.ok((await type(' ')).error);
  assert.ok((await type('k-0815')).ok);
  await until(() => events('commands', 'output').filter((e) => e.done).length === 3);
  const of = (id) => events('commands', 'output').filter((e) => e.id === id);
  assert.match(of('c1').map((e) => e.markdown).join(''), /^Nothing remembered yet/);
  assert.match(of('c2').map((e) => e.markdown).join(''), /^```[^]*from the shell[^]*```\n\n$/);
  assert.match(of('c3')[0].markdown, /6 characters/);
  assert.ok(!JSON.stringify(sent).includes('k-0815'), 'the key went to the process only');
  const list = await ask('live:get', { chat: 'commands', what: 'commands' });
  assert.ok(list.ok && list.data.some((c) => c.name.startsWith('/memory ')));
  await ask('live:open', { chat: 'gets', cwd: dir });
  assert.match((await ask('live:get', { chat: 'gets', what: 'agent', agent: 'nobody' })).error, /no helper/);
  assert.ok(!(await ask('live:get', { chat: 'commands', what: 'secrets' })).ok);
});

test('the session of a helper is followed, and it hears what is said to it', async () => {
  script = ({ ask: words, results }) => {
    if (words !== 'Look around') return results.length ? [{ text: 'All seen.' }] : [{ tool: 'Agent', input: { description: 'Look', prompt: 'Look around' } }];
    return results.length < 2 ? [{ tool: 'Bash', input: { command: 'node -e "setTimeout(() => console.log(1), 700)"' } }] : [{ text: 'Two steps.' }];
  };
  await say('helped', 'send one', { mode: 'bypassPermissions' });
  const { id } = await until(() => events('helped', 'agent').find((e) => e.kind === 'start'));
  assert.ok((await ask('live:watch', { chat: 'helped', agent: id })).ok);
  const { whole } = await until(() => events('helped', 'helper').find((e) => e.whole));
  assert.deepStrictEqual([whole.prompt, whole.messages[0].said], ['Look around', 'Look around']);
  assert.deepStrictEqual(await ask('live:tell', { chat: 'helped', agent: id, text: 'Also the cellar' }), { ok: true });
  assert.ok(!(await ask('live:tell', { chat: 'helped', agent: id, text: '  ' })).ok);
  await until(() => events('helped', 'result').length === 1);
  const own = events('helped', 'helper').filter((e) => e.event).map((e) => e.event.message);
  assert.ok(own.some((m) => m.said === 'Also the cellar' && m.steer), 'it heard it between two steps');
  assert.strictEqual(own.at(-1).content[0].text, 'Two steps.');
  assert.match((await ask('live:tell', { chat: 'helped', agent: id, text: 'Late' })).error, /done/);
  assert.deepStrictEqual((await ask('live:get', { chat: 'helped', what: 'agents' })).data.map((a) => a.id), [id]);
  // Nobody looks any more: nothing comes.
  await ask('live:watch', { chat: 'helped', agent: id, on: false });
  await ask('live:watch', { chat: 'helped', agent: 'nobody' });
  assert.match((await until(() => events('helped', 'helper').find((e) => e.error))).error, /no helper/);
});

test('the output of a background command is told whole, then as it comes', async () => {
  script = ({ results }) => (results.length ? [{ text: 'It runs.' }] : [{ tool: 'Bash', input: { command: 'node -e "console.log(1); setTimeout(() => console.log(2), 900)"', run_in_background: true } }]);
  await say('printed', 'start it', { mode: 'bypassPermissions' });
  const task = (await until(() => events('printed', 'state').find((e) => (e.tasks || []).length))).tasks[0].id;
  assert.ok((await ask('live:watch', { chat: 'printed', task })).ok);
  await until(() => events('printed', 'job').some((e) => e.status !== 'running'));
  const parts = events('printed', 'job');
  assert.strictEqual(parts.map((e) => e.text).join('').replace(/\r/g, ''), '1\n2\n');
  assert.ok(parts.every((e, i) => !i || e.from === parts[i - 1].to), 'each goes on where the last ended');
});

test('the commands of a folder are known without a chat', async () => {
  const list = await ask('live:get', { chat: null, cwd: dir, what: 'commands' });
  assert.ok(list.ok && list.data.length > 3, JSON.stringify(list));
  assert.ok(!sent.some(([, p]) => String(p.chat).startsWith('list of')), 'the window hears nothing of it');
});

test('mode, model and effort change in a running session', async () => {
  await ask('live:open', { chat: 'set', cwd: dir, mode: 'default' });
  await until(() => events('set', 'state').length);
  await ask('live:set', { chat: 'set', mode: 'plan', model: 'play-small', effort: 'high' });
  const now = await until(() => events('set', 'state').find((e) => e.mode === 'plan'));
  assert.deepStrictEqual([now.model, now.effort], ['play-small', 'high']);
  await ask('live:set', { chat: 'set', mode: 'root', model: null });
  const back = await until(() => events('set', 'state').filter((e) => e.model === 'play-large' && e.effort === 'high').pop());
  assert.strictEqual(back.mode, 'plan');
  await ask('live:set', { chat: 'set', effort: null });
  await until(() => events('set', 'state').pop().effort === null);
  assert.strictEqual(closed('set').length, 0, 'it need not start anew for that');
});

test('an idle session is closed and resumed; one that has something to do is not', async () => {
  script = ({ ask: words, results }) => (words === 'ask' && !results.length ? [{ tool: 'Bash', input: { command: 'echo a' } }] : [{ text: 'ok' }]);
  await say('idle', 'hello');
  await until(() => events('idle', 'result').length === 1);
  await say('waiting', 'ask');
  await until(() => events('waiting', 'ask').length);
  live.closeIdle();
  assert.strictEqual(closed('idle').length, 0);
  live.closeIdle(Date.now() + live.timing.idle + 1000);
  assert.strictEqual((await until(() => closed('idle')[0])).why, 'idle');
  assert.strictEqual(closed('waiting').length, 0);
  await ask('live:interrupt', { chat: 'waiting' });
  await say('idle', 'still there?', { sessionId: events('idle', 'ready')[0].session_id });
  await until(() => events('idle', 'result').length === 2);
});

test('a session that films is not idle, however long nothing is said', async () => {
  script = ({ results }) => (results.length ? [{ text: 'Go ahead.' }] : [{ tool: 'Record', input: { do: 'begin', of: 'Harbor', to: 'guide.mp4', goes_on: true } }]);
  await say('films', 'film what I do', { mode: 'bypassPermissions' });
  await until(() => events('films', 'result').length === 1);
  const films = () => events('films', 'state').at(-1).recording || [];
  await until(() => films().length);
  assert.deepStrictEqual(films().map((r) => [r.name, r.goes_on]), [['Harbor', true]]);
  live.closeIdle(Date.now() + live.timing.idle + 1000);
  await wait(150);
  assert.strictEqual(closed('films').length, 0);
  await ask('live:interrupt', { chat: 'films' });
  await until(() => !films().length);
  live.closeIdle(Date.now() + live.timing.idle + 1000);
  assert.strictEqual((await until(() => closed('films')[0])).why, 'idle');
});

test('after the folder is trusted a session starts anew, when it has nothing to do', async () => {
  script = ({ results }) => (results.length ? [{ text: 'ok' }] : [{ tool: 'Bash', input: { command: 'echo a' } }]);
  const { run } = await say('trust', 'go');
  const { id } = await until(() => events('trust', 'ask')[0]);
  live.refresh(dir);
  await wait(200);
  assert.strictEqual(closed('trust').length, 0, 'not in the middle of a turn');
  await ask('live:answer', { chat: 'trust', run, id, choice: 'deny' });
  assert.strictEqual((await until(() => closed('trust')[0])).why, 'idle');
});

test('a window is brought forward by the session that works in it', async () => {
  assert.strictEqual((await ask('live:showWindow', { chat: 'nobody', window: 7 })).ok, false);
  await ask('live:open', { chat: 'windows', cwd: dir });
  assert.deepStrictEqual(await ask('live:showWindow', { chat: 'windows', window: 7 }), { ok: true });
  assert.match((await ask('live:showWindow', { chat: 'windows', window: 8 })).error, /not worked in this window/);
  assert.ok((await ask('live:showWindow', { chat: 'windows', window: '' })).error);
  await ask('live:close', { chat: 'windows' });
});

test('changed settings begin the chats anew, but not the session that changed them', async () => {
  for (const chat of ['settings-1', 'open-1']) await ask('live:command', { chat, cwd: dir, id: `c-${chat}`, line: '/learn Short sentences' });
  await until(() => ['settings-1', 'open-1'].every((chat) => events(chat, 'output').some((e) => e.done)));
  await ask('live:refresh', { cwd: null, except: 'settings-1' });
  await until(() => closed('open-1').length);
  assert.strictEqual(closed('settings-1').length, 0);
  const folder = fs.readdirSync(path.join(config, 'projects'), { recursive: true }).length;
  await ask('live:close', { chat: 'settings-1' });
  await until(() => closed('settings-1').length);
  assert.strictEqual(fs.readdirSync(path.join(config, 'projects'), { recursive: true }).length, folder, 'asking leaves no chat behind');
});

test('while the person writes the program starts, unseen, and the message finds it there', async () => {
  script = () => [{ text: 'ok' }];
  const now = live.running();
  await ask('live:ahead', { cwd: dir, mode: 'acceptEdits' });
  await ask('live:ahead', { cwd: dir, mode: 'acceptEdits' });
  assert.strictEqual(live.running(), now + 1, 'one, however long they write');
  await ask('live:ahead', { cwd: dir, mode: 'plan' });
  assert.strictEqual(live.running(), now + 1, 'and another one instead when it is to be another');
  await wait(600);
  assert.strictEqual(live.working(), 0);
  const folder = () => fs.readdirSync(path.join(config, 'projects'), { recursive: true }).length;
  const files = folder();
  const { run } = await say('ahead', 'one', { mode: 'plan' });
  await until(() => events('ahead', 'result').length === 1);
  assert.strictEqual(live.running(), now + 1, 'no second one was started');
  assert.strictEqual(events('ahead', 'ready').length, 1);
  assert.ok(events('ahead', 'state').every((e) => e.mode === 'plan'));
  assert.ok(folder() > files, 'it is saved from the first message on');
  assert.strictEqual((await say('ahead', 'two', { mode: 'plan' })).run, run);
  await until(() => events('ahead', 'result').length === 2);
  // Written, and thought better of: another chat does not get it.
  await ask('live:ahead', { cwd: dir, mode: 'plan' });
  assert.notStrictEqual((await say('other', 'x', { mode: 'default' })).run, run);
  await until(() => events('other', 'result').length === 1);
  assert.strictEqual(events('other', 'state').at(-1).mode, 'default');
});

test('the beginning of a message is told once, without a word of it, also to a session that only starts', async () => {
  script = () => [{ text: 'ok' }];
  const typed = () => lines.filter(([, line]) => JSON.parse(line).type === 'typing');
  const from = typed().length;
  const now = live.running();
  await ask('live:ahead', { cwd: dir, mode: 'plan', effort: 'low', first: true });
  assert.strictEqual(typed().length, from + 1);
  await ask('live:ahead', { cwd: dir, mode: 'plan', effort: 'low', first: false });
  assert.strictEqual(typed().length, from + 1, 'the next letters say nothing');
  await ask('live:ahead', { cwd: dir, mode: 'plan', effort: 'low', first: true });
  assert.strictEqual(typed().length, from + 2, 'the box was empty in between');
  // Another mode is another session, which has not heard of it.
  await ask('live:ahead', { cwd: dir, mode: 'plan', effort: 'high', first: false });
  assert.strictEqual(typed().length, from + 3);
  assert.notStrictEqual(typed().at(-1)[0], typed().at(-2)[0]);
  const { run } = await say('typed', 'one', { mode: 'plan', effort: 'high' });
  await until(() => events('typed', 'result').length === 1);
  await ask('live:ahead', { chat: 'typed', cwd: dir, mode: 'plan', effort: 'high', first: true });
  assert.strictEqual(typed().length, from + 4);
  assert.strictEqual(typed().at(-1)[0], typed().at(-2)[0], 'the session of the chat hears it');
  assert.strictEqual((await say('typed', 'two', { mode: 'plan', effort: 'high' })).run, run);
  await until(() => events('typed', 'result').length === 2);
  for (const [, line] of typed()) assert.strictEqual(line, '{"type":"typing"}');
  assert.ok(live.running() <= now + 1);
});

test('what is written after a message is told after it, also while the program still starts', async () => {
  script = () => [{ text: 'ok' }];
  const from = lines.length;
  await Promise.all([say('at-once', 'one', { mode: 'dontAsk' }), ask('live:ahead', { chat: 'at-once', cwd: dir, mode: 'dontAsk', first: true })]);
  assert.deepStrictEqual(lines.slice(from).map(([, line]) => JSON.parse(line).type), ['user', 'typing']);
  await until(() => events('at-once', 'result').length === 1);
});

test('looking through many drafts starts one program, for the last of them', async () => {
  const typed = () => lines.filter(([, line]) => line === '{"type":"typing"}').length;
  const before = new Set(lines.map(([pid]) => pid));
  const from = typed();
  const now = live.running();
  const all = Array.from({ length: 10 }, (_, i) => ask('live:ahead', { chat: `draft-${i}`, cwd: dir, sessionId: `draft-${i}`, mode: 'plan', first: true }));
  await Promise.all(all);
  assert.ok(live.running() <= now + 1);
  // It is told through a pipe: on a busy machine that takes a moment.
  await until(() => typed() > from);
  assert.strictEqual(typed(), from + 1);
  assert.strictEqual(new Set(lines.map(([pid]) => pid).filter((pid) => !before.has(pid))).size, 1);
});

test('speaking is heard by the session of the chat, or by the one that starts for it', async () => {
  script = () => [{ text: 'ok' }];
  const told = (id, type) => sent.filter(([channel, p]) => channel === 'voice:event' && p.id === id && p.event.type === type).map(([, p]) => p.event);
  const over = (id) => sent.filter(([channel, p]) => channel === 'voice:done' && p.id === id).length;
  // Nothing is sent yet: the one that is started ahead listens, and is not put away meanwhile.
  const now = live.running();
  assert.ok((await ask('voice:start', { id: 'v1', chat: null, cwd: dir, mode: 'plan' })).levels);
  await until(() => told('v1', 'text').length > 1);
  await ask('live:ahead', { cwd: dir, mode: 'default' });
  await ask('live:refresh', { cwd: dir, except: null });
  assert.strictEqual(over('v1'), 0);
  assert.ok(told('v1', 'levels').length);
  await ask('voice:stop', { id: 'v1' });
  await until(() => over('v1') === 1);
  assert.match(told('v1', 'final')[0].text, /^look at/);
  await until(() => live.running() <= now); // it was to start anew, and could not before

  // In a chat, while it stays usable; what was said goes to nobody.
  const { run } = await say('spoken', 'one', { mode: 'plan' });
  await until(() => events('spoken', 'result').length === 1);
  const from = performance.now();
  await ask('voice:start', { id: 'v2', chat: 'spoken', cwd: dir, mode: 'plan' });
  await until(() => told('v2', 'state').some((e) => e.state === 'listening'));
  const open = performance.now() - from;
  assert.ok(open < 150, `a running session listens at once, not after ${open} ms`);
  assert.strictEqual((await say('spoken', 'two', { mode: 'plan' })).run, run);
  await until(() => events('spoken', 'result').length === 2);
  await ask('voice:cancel', { id: 'v2' });
  await until(() => over('v2') === 1);
  assert.strictEqual(told('v2', 'cancelled').length, 1);
  assert.strictEqual(events('spoken', 'dictation').length, 0);

  // The session ends while someone speaks: the box hears of it.
  await ask('voice:start', { id: 'v3', chat: 'spoken', cwd: dir, mode: 'plan' });
  await until(() => told('v3', 'text').length);
  await ask('live:close', { chat: 'spoken' });
  await until(() => over('v3') === 1);
  assert.strictEqual(sent.find(([channel, p]) => channel === 'voice:done' && p.id === 'v3')[1].code, 1);

  // Taken back before anything could listen.
  const starting = ask('voice:start', { id: 'v4', chat: null, cwd: dir, mode: 'acceptEdits' });
  await ask('voice:cancel', { id: 'v4' });
  await starting;
  await until(() => over('v4') === 1);
  assert.strictEqual(told('v4', 'cancelled').length, 1);
});

test('voice mode ends when they end it, whatever the session does', async () => {
  const { timing } = live;
  const patience = timing.talk;
  timing.talk = 200;
  script = () => [{ text: 'ok' }];
  const talk = (id, word, chat = 'talks') => ask('live:talk', { chat, cwd: dir, mode: 'default', talk: id, do: word, hands: 'free' });
  const told = (id, type, chat = 'talks') => events(chat, 'talk').filter((e) => e.id === id && e.event.type === type);
  const begun = (id) => until(() => told(id, 'state').some((e) => e.event.state === 'listening'));
  const { run } = await talk('t1', 'start');
  await begun('t1');
  // The next one right behind the end of the first: nothing is busy.
  await Promise.all([talk('t1', 'stop'), talk('t2', 'start')]);
  await begun('t2');
  assert.strictEqual(told('t2', 'error').length, 0);
  // A page that was loaded anew knows nothing of the one that runs.
  await talk('t3', 'start');
  await begun('t3');
  assert.strictEqual(told('t2', 'ended').length, 1);
  await talk('t3', 'stop');
  await until(() => told('t3', 'ended').length === 1);
  await wait(timing.talk + 100);
  assert.deepStrictEqual(closed('talks'), [], 'one that ends is not put away');
  // It says nothing any more: then its program ends, and the microphone with it.
  await talk('t4-hangs', 'start');
  await begun('t4-hangs');
  await talk('t4-hangs', 'stop');
  await until(() => closed('talks').length === 1);
  assert.strictEqual(closed('talks')[0].run, run);
  // And the chat goes on, in writing and speaking.
  await talk('t5', 'start');
  await begun('t5');
  await talk('t5', 'stop');
  // From one way of speaking to the other, without a wait: the microphone is never taken.
  const speech = (id) => sent.filter(([channel, p]) => channel === 'voice:event' && p.id === id).map(([, p]) => p.event);
  const dictate = async (id) => {
    await ask('voice:start', { id, chat: 'talks', cwd: dir, mode: 'default' });
    await until(() => speech(id).some((e) => e.state === 'listening'));
  };
  await dictate('w1');
  await Promise.all([ask('voice:cancel', { id: 'w1' }), talk('t7', 'start')]);
  await begun('t7');
  await Promise.all([talk('t7', 'stop'), dictate('w2')]);
  assert.deepStrictEqual([...told('t7', 'error'), ...speech('w2').filter((e) => e.type === 'error')], []);
  await ask('voice:cancel', { id: 'w2' });
  await dictate('w3-hangs');
  const before = closed('talks').length;
  await ask('voice:cancel', { id: 'w3-hangs' });
  await until(() => closed('talks').length === before + 1);
  // Ended before the program was there: it never listens.
  const starting = talk('t6', 'start', 'talks-late');
  await talk('t6', 'stop', 'talks-late');
  await starting;
  await until(() => events('talks-late', 'ready').length);
  await wait(150);
  assert.deepStrictEqual(told('t6', 'state', 'talks-late'), []);
  timing.talk = patience;
});

test('a connection changed by hand: the next message goes to the new one', async () => {
  script = () => [{ text: 'ok' }];
  const { run } = await say('changed', 'one');
  await until(() => events('changed', 'result').length === 1);
  const file = path.join(process.env.MECCHA_CONFIG_DIR, 'config.json');
  const before = fs.readFileSync(file, 'utf8');
  const config = JSON.parse(before);
  config.provider.api_key = 'another-key';
  fs.writeFileSync(file, JSON.stringify(config));
  try {
    assert.notStrictEqual((await say('changed', 'two')).run, run);
    await until(() => events('changed', 'result').length === 2);
  } finally {
    fs.writeFileSync(file, before);
  }
});

test('what cannot start says so in words', async () => {
  const gone = await say('gone', 'x', { cwd: path.join(work, 'nowhere') });
  assert.strictEqual(gone.failure.title, 'This folder is no longer there');
  assert.ok((await say('../x', 'x')).error);
  assert.ok((await say('empty', '   ')).error);
  assert.ok((await ask('live:interrupt', { chat: 'nobody' })).error);
});

test('everything ends with the app', async () => {
  script = ({ ask: words, results }) => (results.length ? [{ text: 'ok' }] : [{ tool: 'Bash', input: { command: 'node beat.js', run_in_background: words === 'back' } }]);
  await until(() => live.working() === 0);
  await say('last', 'front', { mode: 'bypassPermissions' });
  await say('last2', 'back', { mode: 'bypassPermissions' });
  await until(() => events('last2', 'result').length === 1 && events('last', 'assistant').length === 1);
  await until(() => events('last2', 'state').some((s) => s.tasks.length));
  assert.strictEqual(live.working(), 2, 'a command in the background counts');
  live.stopAll();
  await live.settled();
  assert.strictEqual(live.running(), 0);
  await wait(400);
  const size = fs.statSync(path.join(dir, 'beat.txt')).size;
  await wait(400);
  assert.strictEqual(fs.statSync(path.join(dir, 'beat.txt')).size, size);
});

test('a program without `live` still answers, one process per message', async () => {
  // `node` knows no `live`, so it is an older program; a small script plays one.
  live.useStandIn(null);
  const old = path.join(work, 'old.js');
  fs.writeFileSync(old, `if (process.argv.includes('stream-json') || process.execArgv.concat(process.argv).join().includes('stream-json')) {
    let words = ''; process.stdin.on('data', (d) => { words += d; }); process.stdin.on('end', () => {
      const say = (e) => process.stdout.write(JSON.stringify(e) + '\\n');
      say({ type: 'system', subtype: 'init', session_id: 'old-1' });
      if (words === 'die') process.exit(4);
      setTimeout(() => { say({ type: 'result', subtype: 'success', result: words }); process.exit(0); }, words === 'slow' ? 60000 : 100);
    });
  }`);
  assert.strictEqual(await live.hasLive(), false);
  live.useStandIn({ file: process.execPath, args: [old], full: false });
  const first = await say('old', 'hello');
  assert.deepStrictEqual([first.ok, first.full], [true, false]);
  await say('old', 'second', { when: 'next' });
  await until(() => events('old', 'result').length === 2);
  assert.deepStrictEqual(events('old', 'result').map((r) => r.result), ['hello', 'second']);
  assert.strictEqual(events('old', 'turn').length, 2);
  live.timing.grace = 500;
  await say('old', 'slow');
  await until(() => events('old', 'system').length === 3);
  await ask('live:interrupt', { chat: 'old' });
  await until(() => events('old', 'result').some((r) => r.subtype === 'interrupted'));
  await ask('live:command', { chat: 'old', id: 'c9', line: '!dir', cwd: dir });
  assert.match(events('old', 'output')[0].markdown, /Update it/);
  await say('old', 'die');
  assert.strictEqual((await until(() => closed('old')[0])).why, 'crash');
  live.useStandIn(fake);
});
