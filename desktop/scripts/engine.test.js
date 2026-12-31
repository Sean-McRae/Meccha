'use strict';

// The engine and the saved state, without a window: a bridge that only
// remembers what it was asked.

const { test, beforeEach } = require('node:test');
const assert = require('node:assert');

const listeners = {};
const sent = [];
const aborted = [];
const saves = [];
let answer = { ok: true };
let stored = null;
const hear = (name) => (cb) => { listeners[name] = cb; };
globalThis.window = {
  addEventListener() {},
  meccha: {
    initial: { platform: 'linux', prefs: {} },
    chatSend: async (p) => { sent.push(p); return answer; },
    chatAbort: async (id) => { aborted.push(id); },
    onChatEvent: hear('event'),
    onChatStderr: hear('stderr'),
    onChatDone: hear('done'),
    storeLoad: async () => stored,
    storeSave: async (u) => { saves.push(u); return { ok: true, missing: [] }; },
    storeSaveNow: () => ({ ok: true, missing: [] }),
    notify: async () => {},
  },
};

const parts = (async () => {
  const store = await import('../renderer/js/state.js');
  const engine = await import('../renderer/js/chat/engine.js');
  const bus = await import('../renderer/js/bus.js');
  engine.installEngine();
  return { store, engine, bus };
})();

const tick = () => new Promise((r) => setTimeout(r, 0));
const event = (id, ...events) => listeners.event({ id, events });
const delta = (text) => ({ type: 'stream_event', event: { delta: { type: 'text_delta', text } } });
const result = (fields = {}) => ({ type: 'result', subtype: 'success', is_error: false, result: 'Done', ...fields });

beforeEach(async () => {
  const { store } = await parts;
  for (const list of [sent, aborted, saves]) list.length = 0;
  answer = { ok: true };
  Object.assign(store.state, store.migrate({ workspaces: [{ path: '/a', name: 'a' }] }));
});

test('two chats answer at the same time without mixing', async () => {
  const { store, engine } = await parts;
  const one = store.createChat();
  const two = store.createChat();
  await engine.send('first', { chatId: one.id });
  await engine.send('second', { chatId: two.id });
  assert.deepStrictEqual(engine.runningChats(), [one.id, two.id]);
  const [a, b] = sent.map((s) => s.id);
  event(a, { type: 'system', subtype: 'init', session_id: 's-1', model: 'm' }, delta('A1 '));
  event(b, { type: 'system', subtype: 'init', session_id: 's-2', model: 'm' }, delta('B1'));
  event(a, delta('A2'));
  assert.strictEqual(one.messages[1].blocks[0].text, 'A1 A2');
  assert.strictEqual(two.messages[1].blocks[0].text, 'B1');
  event(a, { type: 'assistant', message: { content: [{ type: 'text', text: 'A1 A2' }] } }, result());
  listeners.done({ id: a, code: 0 });
  assert.strictEqual(engine.isRunning(one.id), false);
  assert.strictEqual(engine.isRunning(two.id), true);
  assert.strictEqual(one.unread, true, 'its reply came while another chat was open');
  assert.strictEqual(one.sessionId, 's-1');
  await engine.send('more', { chatId: one.id });
  assert.strictEqual(sent[2].sessionId, 's-1');
  for (const s of sent) listeners.done({ id: s.id, code: 0 });
});

test('a message waits its turn; after a stop only one written since goes out', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  await engine.send('two', { chatId: chat.id, allowedTools: ['Bash(npm test)'] });
  await engine.send('three', { chatId: chat.id });
  assert.strictEqual(engine.queued(chat.id).length, 2);
  listeners.done({ id: sent[0].id, code: 0 });
  await tick();
  assert.strictEqual(sent[1].prompt, 'two');
  assert.deepStrictEqual(sent[1].allowedTools, ['Bash(npm test)']);
  engine.stop(chat.id);
  engine.stop(chat.id);
  assert.deepStrictEqual(aborted, [sent[1].id], 'stopped once');
  await engine.send('four', { chatId: chat.id });
  listeners.done({ id: sent[1].id, code: 141 });
  await tick();
  assert.strictEqual(sent[2].prompt, 'four');
  assert.deepStrictEqual(sent[2].allowedTools, [], 'the permission was for one message');
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => q.text), ['three']);
  const stopped = chat.messages[3];
  assert.strictEqual(stopped.stopped, true);
  assert.ok(!stopped.failure && !stopped.error);
  engine.stop(chat.id);
  listeners.done({ id: sent[2].id, code: 141 });
  await tick();
  assert.strictEqual(sent.length, 3, 'a stop does not start what was waiting');
  await engine.sendQueued(chat.id, engine.queued(chat.id)[0].id);
  assert.strictEqual(sent[3].prompt, 'three');
  listeners.done({ id: sent[3].id, code: 0 });
});

test('allow and continue: those rules, one message, never a wider one', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('test it', { chatId: chat.id });
  const id = sent[0].id;
  const denial = (command, n) => ({ tool_name: 'Bash', tool_use_id: `t${n}`, tool_input: { command }, reason: 'Bash requires approval' });
  event(id, { type: 'assistant', message: { content: [{ type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'npm test' } }] } }, result({ permission_denials: [denial('npm test', 1)] }));
  listeners.done({ id, code: 0 });
  assert.strictEqual(chat.messages[1].blocks[0].status, 'denied');
  await engine.allowAndContinue(chat.id);
  assert.deepStrictEqual(sent[1].allowedTools, ['Bash(npm test)']);
  assert.match(sent[1].prompt, /npm test/);
  event(sent[1].id, result({ permission_denials: [denial('rm -r out', 2)] }));
  listeners.done({ id: sent[1].id, code: 0 });
  const refused = await engine.allowAndContinue(chat.id, chat.messages[3].denials);
  assert.ok(refused.error);
  assert.strictEqual(sent.length, 2);
});

test('failures: refused start, error result, lost session, crash', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat({ sessionId: 'gone' });
  answer = { error: 'x', failure: { title: 'No model is connected yet', detail: 'd', action: 'settings.open' } };
  await engine.send('hi', { chatId: chat.id });
  assert.strictEqual(chat.messages[1].failure.action, 'settings.open');
  assert.ok(chat.messages[1].done && !engine.isRunning(chat.id));
  answer = { ok: true };
  await engine.send('hi', { chatId: chat.id });
  listeners.stderr({ id: sent[1].id, line: "\u001b[31m✗\u001b[0m Session 'gone' was not found" });
  listeners.done({ id: sent[1].id, code: 1 });
  assert.strictEqual(chat.messages[3].failure.title, 'Meccha no longer remembers this chat');
  assert.strictEqual(chat.sessionId, null);
  await engine.send('hi', { chatId: chat.id });
  event(sent[2].id, delta('Half'), result({ is_error: true, subtype: 'error_during_execution', result: 'Half\n\n[Provider error: HTTP 500: {}]' }));
  listeners.done({ id: sent[2].id, code: 1 });
  assert.strictEqual(chat.messages[5].failure.title, 'The model server has a problem');
  assert.strictEqual(chat.messages[5].blocks[0].text, 'Half');
  await engine.send('hi', { chatId: chat.id });
  listeners.done({ id: sent[3].id, code: null, signal: 'SIGSEGV' });
  assert.match(chat.messages[7].failure.detail, /SIGSEGV/);
});

test('a chat deleted while it works is stopped and says nothing', async () => {
  const { store, engine, bus } = await parts;
  const chat = store.createChat();
  let finished = 0;
  const off = bus.on('finished', () => { finished += 1; });
  await engine.send('hi', { chatId: chat.id });
  store.removeChat(chat.id);
  assert.deepStrictEqual(aborted, [sent[0].id]);
  event(sent[0].id, delta('late'));
  listeners.done({ id: sent[0].id, code: 141 });
  assert.strictEqual(finished, 0);
  assert.strictEqual(chat.messages[1].done, true, 'whole again if it is brought back');
  if (typeof off === 'function') off();
});

test('the CLI speaks to a terminal: those lines do not reach the reply', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  for (const line of ['! 1 action was not allowed: npm test', 'This is a restricted folder: hooks are off', 'A real warning', 'A real warning']) listeners.stderr({ id: sent[0].id, line });
  assert.deepStrictEqual(chat.messages[1].notes, ['A real warning']);
  assert.strictEqual(chat.untrusted, true);
  listeners.done({ id: sent[0].id, code: 0 });
});

test('thinking knows how long it took, also after the whole message came', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const { id } = sent[0];
  const think = (thinking) => ({ type: 'stream_event', event: { delta: { type: 'thinking_delta', thinking } } });
  event(id, think('Hm'));
  const msg = chat.messages[1];
  assert.ok(msg.blocks[0].startedAt && !msg.blocks[0].endedAt);
  await new Promise((r) => setTimeout(r, 30));
  event(id, think(' so'), delta('Yes'));
  const took = msg.blocks[0].endedAt - msg.blocks[0].startedAt;
  assert.ok(took >= 25, `${took} ms`);
  event(id, { type: 'assistant', message: { content: [{ type: 'thinking', thinking: 'Hm so' }, { type: 'text', text: 'Yes' }] } });
  assert.deepStrictEqual(msg.blocks.map((b) => [b.type, !!b.live]), [['thinking', false], ['text', false]]);
  assert.strictEqual(msg.blocks[0].endedAt - msg.blocks[0].startedAt, took);
  // The connection broke in the middle: the answer starts over.
  event(id, think('Again'), delta('Half'), { type: 'system', subtype: 'api_retry', attempt: 1, error: 'x', discarded_partial: true }, think('Anew'));
  assert.strictEqual(msg.blocks.length, 3);
  assert.strictEqual(msg.blocks[2].text, 'Anew');
  listeners.done({ id, code: 0 });
  assert.ok(msg.blocks[2].endedAt);
});

test('only helpers that still work are counted', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const { id } = sent[0];
  const msg = chat.messages[1];
  const state = (agent_id, name) => ({ type: 'system', subtype: 'subagent_state', agent_id, state: name, position: 1 });
  const call = (toolId, name, input = {}) => ({ type: 'assistant', message: { content: [{ type: 'tool_use', id: toolId, name, input }] } });
  const answer = (toolId, content) => ({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: toolId, content }] } });
  event(id, call('a', 'Agent'), state('s-sub-1', 'running'), state('s-sub-1-sub-7', 'running'), state('s-sub-2', 'queued'), state('s-sub-3', 'running'), state('s-sub-10', 'running'));
  assert.strictEqual(Object.keys(msg.agents).length, 5);
  event(id, answer('a', 'The report.\n\n[agent_id: s-sub-1]'));
  assert.deepStrictEqual(Object.keys(msg.agents), ['s-sub-2', 's-sub-3', 's-sub-10'], 'with its own helpers, and none that only looks alike');
  event(id, call('b', 'Agent'), answer('b', 'Started background agent s-sub-2 (x). Its report will arrive as an <agent-report id="s-sub-2"> message.\n\n[agent_id: s-sub-2]'));
  assert.ok('s-sub-2' in msg.agents);
  event(id, call('c', 'AgentWait'), answer('c', '<agent-report id="s-sub-2" type="x" status="done">\nok\n</agent-report>'));
  event(id, call('d', 'TaskStop', { task_id: 's-sub-3' }), answer('d', 'Stopped'));
  assert.deepStrictEqual(Object.keys(msg.agents), ['s-sub-10']);
  listeners.done({ id, code: 0 });
  assert.ok(!msg.agents);
});

test('a chat is called after its first sentence, never cut inside a word', async () => {
  const { engine } = await parts;
  const names = {
    'Fix the import. It puts bookings on the wrong day.': 'Fix the import',
    'Why is the nightly import so slow? I need to know.': 'Why is the nightly import so slow?',
    'Hi. Can you look at version 0.22.5 of the parser? Thanks': 'Hi. Can you look at version 0.22.5 of the parser?',
    '\n\n  Rename   the folder\nand more': 'Rename the folder',
    'Wait...': 'Wait...',
    'Please find out why the bookings that people make in the evening land on the wrong day': 'Please find out why the bookings that people make in the…',
    [`${'a'.repeat(59)} b c`]: `${'a'.repeat(59)}…`,
    [`${'a'.repeat(60)} b`]: `${'a'.repeat(60)}…`,
    [`${'日本'.repeat(40)}`]: `${'日本'.repeat(30)}…`,
    [`${'🙂'.repeat(61)}`]: `${'🙂'.repeat(60)}…`,
  };
  for (const [text, name] of Object.entries(names)) assert.strictEqual(engine.titleOf(text), name);
});

// What 0.22.5 wrote.
const OLD = {
  workspaces: [{ path: '/work/atlas', name: 'atlas' }, null, { path: '/work/harbor' }],
  activeWorkspace: '/work/atlas',
  view: 'chat',
  permissionMode: 'bypassPermissions',
  activeChat: { '/work/atlas': 'c1', '/work/harbor': 'missing' },
  chats: {
    c1: {
      id: 'c1', workspace: '/work/atlas', title: 'Fix dates', sessionId: 's-1', model: 'm', untrusted: false, updatedAt: 5,
      messages: [
        { role: 'user', text: 'Fix it' },
        { role: 'assistant', done: true, error: false, status: '', model: 'm', meta: { turns: 2, denials: 1 }, notes: ['Denied: 1 action(s). Use the Terminal view to answer.', 'kept'], blocks: [{ type: 'text', text: 'Done' }] },
        { role: 'user', text: 'More' },
        { role: 'assistant', done: false, status: 'Working', notes: [], blocks: [{ type: 'tool', id: 't', name: 'Bash', status: 'running' }] },
      ],
    },
    broken: null,
  },
};

test('state of 0.22.5 loads, as an object or as text', async () => {
  const { store } = await parts;
  for (const saved of [structuredClone(OLD), JSON.stringify(OLD)]) {
    stored = saved;
    await store.loadState();
    const { state } = store;
    assert.strictEqual(state.version, 2);
    assert.strictEqual(state.permissionMode, 'bypassPermissions');
    assert.deepStrictEqual(state.workspaces.map((w) => w.name), ['atlas', 'harbor']);
    assert.deepStrictEqual(state.activeChat, { '/work/atlas': 'c1' });
    assert.strictEqual(state.prefs.onboarded, true);
    assert.strictEqual(state.prefs.theme, 'system');
    const chat = store.currentChat();
    assert.deepStrictEqual(chat.messages[0].attachments, []);
    assert.deepStrictEqual(chat.messages[1].notes, ['kept']);
    assert.ok(chat.messages[3].done && chat.messages[3].stopped);
    assert.strictEqual(chat.messages[3].blocks[0].status, 'stopped');
    assert.strictEqual(chat.pinned, false);
  }
  stored = null;
});

test('only changed chats are sent to be saved', async () => {
  const { store } = await parts;
  stored = JSON.stringify({ workspaces: [{ path: '/a' }], activeWorkspace: '/a', activeChat: { '/a': 'c0' }, chats: Object.fromEntries([0, 1, 2, 3].map((n) => [`c${n}`, { id: `c${n}`, workspace: '/a', updatedAt: n, messages: [] }])) });
  await store.loadState();
  stored = null;
  assert.deepStrictEqual(Object.keys(store.changes().chats), ['c0'], 'the open one always');
  store.updateChat('c2', { title: 'New name' });
  const next = store.changes();
  assert.deepStrictEqual(Object.keys(next.chats), ['c0', 'c2']);
  assert.deepStrictEqual(next.ids, ['c0', 'c1', 'c2', 'c3']);
  assert.ok(!('chats' in JSON.parse(next.base)));
  const gone = store.state.chats.c3;
  store.removeChat('c3');
  assert.deepStrictEqual(store.changes().ids, ['c0', 'c1', 'c2']);
  store.restoreChat(gone);
  assert.ok('c3' in store.changes().chats, 'brought back: sent again');
});

test('notices say what the person would come back for', async () => {
  const { noticeFor, plain } = await import('../renderer/js/notify.js');
  const chat = { title: 'Fix dates' };
  const text = (t) => ({ type: 'text', text: t });
  assert.deepStrictEqual(noticeFor(chat, { blocks: [text('## Done\n- **12** tests in `dates.ts` pass, see [log](x)')] }), { title: 'Fix dates', body: 'Done 12 tests in dates.ts pass, see log' });
  assert.strictEqual(noticeFor(chat, { blocks: [], denials: [{ tool: 'Bash', summary: 'npm test' }] }).body, 'Needs your yes: npm test');
  assert.match(noticeFor(chat, { blocks: [], failure: { title: 'The key was refused', detail: 'Check it.' } }).body, /^The key was refused\. Check it/);
  assert.strictEqual(noticeFor(chat, { blocks: [], stopped: true }), null);
  assert.strictEqual(plain('snake_case_name stays', 100), 'snake_case_name stays');
  assert.ok(plain('word '.repeat(100)).length <= 161);
});

test('a reply that the app itself ended is stopped, not crashed, and nothing waiting goes out', async () => {
  const { store, engine } = await parts;
  for (const code of [1, 0]) {
    sent.length = 0;
    const chat = store.createChat();
    await engine.send('first', { chatId: chat.id });
    chat.queue = [{ id: 'q', text: 'later', attachments: [] }];
    listeners.done({ id: sent[0].id, code, stopped: true });
    const msg = chat.messages.at(-1);
    assert.strictEqual(msg.stopped, true);
    assert.ok(!msg.error && !msg.failure);
    assert.strictEqual(sent.length, 1, 'the waiting message stays');
    assert.strictEqual(chat.queue.length, 1);
  }
});
