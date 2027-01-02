'use strict';

// The engine and the saved state, without a window: a bridge that only
// remembers what it was asked.

const { test, beforeEach } = require('node:test');
const assert = require('node:assert');

const listeners = {};
const calls = []; // [name, payload] of everything the bridge was asked
const saves = [];
let answer = {};
let run = 1;
let takeBack = async ({ ids }) => ({ ok: true, free: ids, taken: [] });
let stored = null;
const hear = (name) => (cb) => { listeners[name] = cb; };
const live = (name) => async (p) => { calls.push([name, p]); if (name === 'liveTakeBack') return takeBack(p); return { ok: true, run, full: true, ...answer }; };
globalThis.window = {
  addEventListener() {},
  meccha: {
    initial: { platform: 'linux', prefs: {} },
    ...Object.fromEntries(['liveOpen', 'liveAhead', 'liveSend', 'liveUnqueue', 'liveTakeBack', 'liveInterrupt', 'liveAnswer', 'liveCommand', 'liveSet', 'liveGet', 'liveStopTask', 'liveClose'].map((name) => [name, live(name)])),
    onLiveEvent: hear('event'),
    onLiveStderr: hear('stderr'),
    onLiveClosed: hear('closed'),
    sessionsList: async () => ({ ok: true, sessions: [] }),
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

const tick = (ms = 0) => new Promise((r) => setTimeout(r, ms));
const asked = (name) => calls.filter(([n]) => n === name).map(([, p]) => p);
const event = (chat, ...events) => listeners.event({ chat: chat.id, run, events });
const closed = (chat, fields = {}) => listeners.closed({ chat: chat.id, run, why: 'crash', code: 1, signal: null, error: null, ...fields });
const delta = (text) => ({ type: 'stream_event', event: { delta: { type: 'text_delta', text } } });
const result = (fields = {}) => ({ type: 'result', subtype: 'success', is_error: false, result: 'Done', ...fields });
const use = (id, name, input = {}) => ({ type: 'assistant', message: { content: [{ type: 'tool_use', id, name, input }] } });
const back = (id, content, bad = false) => ({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: id, content, is_error: bad }] } });

beforeEach(async () => {
  const { store, bus } = await parts;
  answer = {};
  run = 1;
  Object.assign(store.state, store.migrate({ workspaces: [{ path: '/a', name: 'a' }] }));
  bus.emit('chats');
  for (const list of [calls, saves]) list.length = 0;
});

test('the first content of the box is told to a session that runs, the letters after it are not', async () => {
  const { store, engine } = await parts;
  engine.startAhead(true);
  engine.startAhead();
  assert.deepStrictEqual(asked('liveAhead').map((p) => [p.chat, p.cwd, p.first]), [[null, '/a', true]]);
  const chat = store.createChat();
  await engine.send('secret words', { chatId: chat.id });
  calls.length = 0;
  engine.startAhead();
  assert.strictEqual(asked('liveAhead').length, 0);
  engine.startAhead(true);
  assert.deepStrictEqual(asked('liveAhead').map((p) => [p.chat, p.first]), [[chat.id, true]]);
  assert.deepStrictEqual(Object.keys(asked('liveAhead')[0]).sort(), ['autonomy', 'chat', 'copy', 'cwd', 'effort', 'first', 'mode', 'model', 'sessionId']);
});

test('full autonomy: for one chat, told to its session, and shown as that session says', async () => {
  const { store, engine } = await parts;
  const autonomy = await import('../renderer/js/autonomy.js');
  const on = () => autonomy.autonomyHere().on;
  // Before there is a chat it waits for the one that is begun, and only for that.
  store.setChatAutonomy(null, 'full');
  assert.ok(on());
  const chat = store.createChat();
  assert.strictEqual(store.chatAutonomy(null), null);
  await engine.send('go', { chatId: chat.id });
  assert.strictEqual(asked('liveSend')[0].autonomy, 'full');
  assert.strictEqual(asked('liveSend')[0].mode, 'acceptEdits', 'the mode is the one that was chosen');
  assert.strictEqual(store.state.permissionMode, 'bypassPermissions', 'the window shows that nothing asks');
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', autonomy: 'full' });
  assert.ok(on());
  // Off, in the middle of the reply.
  store.setChatAutonomy(chat, null);
  engine.pushAutonomy();
  assert.deepStrictEqual(asked('liveSet'), [{ chat: chat.id, autonomy: null }], 'the mode was never another one');
  assert.strictEqual(store.state.permissionMode, 'acceptEdits');
  assert.ok(!on());
  event(chat, { type: 'state', autonomy: 'ask' });
  // A session may refuse: then it is not on, and is not wished again.
  store.setChatAutonomy(chat, 'full');
  engine.pushAutonomy();
  assert.ok(on());
  await tick(1600);
  assert.ok(!on());
  assert.strictEqual(store.chatAutonomy(chat), null);
  // On for every chat: those without a choice of their own read it again.
  calls.length = 0;
  autonomy.everywhereIs(true);
  assert.deepStrictEqual(asked('liveSet'), [{ chat: chat.id, autonomy: null }]);
  assert.deepStrictEqual(autonomy.autonomyHere(), { on: true, chat: false, everywhere: true });
  event(chat, { type: 'state', autonomy: 'full' }, result({ account: { did: [{ kind: 'sent', what: 'Hello', to: 'Robin' }], left: [] } }));
  assert.strictEqual(chat.messages.at(-1).account.did[0].what, 'Hello');
  autonomy.everywhereIs(false);
  assert.ok(!on());
  // Whoever chooses a mode that asks is asked; one that only plans holds it back.
  store.setChatAutonomy(chat, 'full');
  engine.pushAutonomy();
  store.setPermissionMode('plan');
  assert.deepStrictEqual([on(), store.state.permissionMode, asked('liveSet').at(-1).mode], [true, 'plan', 'plan']);
  store.setPermissionMode('default');
  engine.pushAutonomy();
  assert.deepStrictEqual([on(), store.state.permissionMode, store.chatAutonomy(chat)], [false, 'default', 'ask']);
  assert.strictEqual(asked('liveSet').at(-1).mode, 'default');
  store.setPermissionMode('acceptEdits');
  assert.strictEqual(store.createChat().settings, undefined, 'the next chat does not take it over');
});

test('a skill that was made stands under its reply, once, and the list of commands is read again', async () => {
  const { store, engine } = await parts;
  const bus = await import('../renderer/js/bus.js');
  const chat = store.createChat();
  await engine.send('make a skill', { chatId: chat.id });
  let told = 0;
  bus.on('abilities', (cwd) => cwd === chat.workspace && (told += 1));
  const state = (abilities, skills) => event(chat, { type: 'state', abilities, new_skills: skills });
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', abilities: 0, new_skills: [] }, { type: 'turn', id: asked('liveSend')[0].id });
  assert.strictEqual(told, 0, 'nothing came');
  state(1, ['tide']);
  state(1, ['tide']);
  assert.strictEqual(told, 1);
  const first = chat.messages.at(-1);
  assert.deepStrictEqual(first.skills, ['tide']);
  event(chat, result({}));
  await engine.send('and another', { chatId: chat.id });
  event(chat, { type: 'turn', id: asked('liveSend')[1].id });
  state(2, ['ebb', 'tide']);
  assert.deepStrictEqual([first.skills, chat.messages.at(-1).skills, told], [['tide'], ['ebb'], 2]);
});

test('with full autonomy a mode that asks is sent only when the person picks one', async () => {
  const { store, engine } = await parts;
  const autonomy = await import('../renderer/js/autonomy.js');
  const chat = store.createChat();
  await engine.send('go', { chatId: chat.id });
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', mode: 'acceptEdits', autonomy: 'ask' });
  store.setChatAutonomy(chat, 'full');
  engine.pushAutonomy();
  event(chat, { type: 'state', mode: 'acceptEdits', autonomy: 'full' });
  // Another model, and a plan that was agreed to, which leaves the session in a mode that asks.
  store.setModel({ model: 'other' });
  store.setPermissionMode('plan');
  event(chat, { type: 'state', mode: 'plan', autonomy: 'full' }, { type: 'state', mode: 'default', autonomy: 'full' });
  await tick(1600);
  assert.deepStrictEqual(asked('liveSet').map((p) => p.mode).filter(Boolean), ['plan']);
  assert.deepStrictEqual([autonomy.autonomyHere().on, chat.settings.mode, store.state.permissionMode], [true, 'default', 'bypassPermissions']);
  store.setPermissionMode('acceptEdits');
  engine.pushAutonomy();
  assert.deepStrictEqual([autonomy.autonomyHere().on, asked('liveSet').at(-1).mode || asked('liveSet').at(-2).mode], [false, 'acceptEdits']);
});

test('full autonomy that a session ended itself does not come back, and can be switched on again', async () => {
  const { store, engine } = await parts;
  const autonomy = await import('../renderer/js/autonomy.js');
  const chat = store.createChat();
  store.setChatAutonomy(chat, 'full');
  await engine.send('go', { chatId: chat.id });
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', mode: 'acceptEdits', autonomy: 'ask' }, { type: 'state', mode: 'acceptEdits', autonomy: 'full' });
  assert.strictEqual(store.chatAutonomy(chat), 'full', 'its first line is from before it was told');
  event(chat, { type: 'state', mode: 'default', autonomy: 'ask' });
  assert.deepStrictEqual([autonomy.autonomyHere().on, store.chatAutonomy(chat), store.state.permissionMode], [false, 'ask', 'default']);
  assert.deepStrictEqual(asked('liveSet'), []);
  store.setChatAutonomy(chat, 'full');
  engine.pushAutonomy();
  assert.deepStrictEqual(asked('liveSet'), [{ chat: chat.id, autonomy: 'full' }]);
});

test('what is settled with full autonomy is told for each open ask', async () => {
  const { store, engine } = await parts;
  const { settledWith } = await import('../renderer/js/autonomy.js');
  const chat = store.createChat();
  await engine.send('go', { chatId: chat.id });
  const open = (id, fields) => event(chat, { type: 'ask', id, kind: 'permission', tool: 'Bash', tool_use_id: `t${id}`, title: 'Run a command', input: { command: `npm run ${id}` }, ...fields });
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', mode: 'acceptEdits', autonomy: 'ask' }, use('ta4', 'Bash', { command: 'npm run a4' }));
  open('a1', { autonomy: 'waits' });
  open('a2'); // an older program
  assert.deepStrictEqual(settledWith(), []);
  open('a3', { kind: 'question', title: '', questions: [{ question: 'Which color?', options: [] }], autonomy: 'decided' });
  open('a4', { autonomy: 'runs' });
  open('a5', { autonomy: 'left' });
  const words = [
    'The open question goes ahead too: Run a command: npm run a4.',
    'The open question is not done, one of your rules or a safety check holds it: Run a command: npm run a5.',
    'Meccha answers its open question itself: Which color?',
  ];
  assert.deepStrictEqual(settledWith().map((l) => l.text), words);
  // Another chat on the screen: only "every chat" reaches this one, and names it.
  const other = store.createChat();
  assert.deepStrictEqual([settledWith().length, settledWith({ every: true }).length], [0, 3]);
  assert.match(settledWith({ every: true })[0].text, /^The open question in “.+” goes ahead too: /);
  store.setChatAutonomy(chat, 'ask');
  assert.deepStrictEqual(settledWith({ every: true, chat: other }), [], 'a choice of its own holds');
  store.setChatAutonomy(chat, null);
  // A mode changes what becomes of one: it is said again, and is the same ask in the same place.
  const [first] = chat.asks;
  chat.unread = false;
  open('a1', { autonomy: 'runs' });
  assert.deepStrictEqual([chat.asks[0] === first, chat.asks.length, chat.unread], [true, 5, false]);
  assert.match(settledWith({ chat })[0].text, /npm run a1\.$/);
  open('a1', { autonomy: 'waits' });
  assert.ok(!settledWith({ chat }).some((l) => l.text.includes('a1')));
  // Closed by it, a yes that was on its way was none.
  engine.answer(chat.id, 'a4', { choice: 'allow' });
  open('a4', { autonomy: 'runs' });
  assert.ok(!settledWith({ chat }).some((l) => l.text.includes('a4')), 'it is answered already, also when it is said again');
  event(chat, { type: 'ask_closed', id: 'a4', why: 'autonomy' });
  const tool = chat.messages.flatMap((m) => m.blocks || []).find((b) => b.id === 'ta4');
  assert.strictEqual(tool.decision, undefined);
});

test('what was done without asking is listed in words, also a kind nobody named', async () => {
  const { accountOf } = await import('../renderer/js/chat/account.js');
  assert.deepStrictEqual(accountOf(undefined), []);
  assert.deepStrictEqual(accountOf({ did: 'x', left: [null, {}] }), []);
  const [done, decided, left] = accountOf({ did: [{ kind: 'sent', what: 'Hello', where: 'Mail', to: 'Robin' }, { kind: 'moved', what: 'a.txt' }], decided: [{ question: 'A or B?' }], left: [{ what: 'Sign in', why: 'needs your password' }] });
  assert.deepStrictEqual(done.rows.map((r) => [r.did, r.what, r.more]), [['Sent', 'Hello', 'to Robin, in Mail'], ['Moved', 'a.txt', '']]);
  assert.deepStrictEqual([decided.rows[0].what, left.rows[0].more], ['A or B?', 'needs your password']);
});

test('two chats answer at the same time without mixing', async () => {
  const { store, engine } = await parts;
  const one = store.createChat();
  const two = store.createChat();
  await engine.send('first', { chatId: one.id });
  await engine.send('second', { chatId: two.id });
  assert.deepStrictEqual(engine.runningChats(), [one.id, two.id]);
  event(one, { type: 'ready', protocol: 1, session_id: 's-1' }, { type: 'turn', id: asked('liveSend')[0].id }, { type: 'system', subtype: 'init', session_id: 's-1', model: 'm' }, delta('A1 '));
  event(two, { type: 'system', subtype: 'init', session_id: 's-2', model: 'm' }, delta('B1'));
  event(one, delta('A2'));
  assert.strictEqual(one.messages[1].blocks[0].text, 'A1 A2');
  assert.strictEqual(two.messages[1].blocks[0].text, 'B1');
  event(one, { type: 'assistant', message: { content: [{ type: 'text', text: 'A1 A2' }] } }, result());
  assert.strictEqual(engine.isRunning(one.id), false);
  assert.strictEqual(engine.isRunning(two.id), true);
  assert.strictEqual(one.unread, true, 'its reply came while another chat was open');
  await engine.send('more', { chatId: one.id });
  assert.strictEqual(asked('liveSend')[2].sessionId, 's-1');
  assert.strictEqual(one.messages.length, 4);
});

test('a message goes into the running reply, where it was taken in', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  event(chat, delta('Before '));
  await engine.send('and two', { chatId: chat.id, attachments: [{ path: '/a/x.png', name: 'x.png', kind: 'image' }] });
  const { id, when, files } = asked('liveSend')[1];
  assert.deepStrictEqual([when, files], ['now', ['/a/x.png']]);
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => [q.text, q.when, q.sent]), [['and two', 'now', true]]);
  event(chat, { type: 'queue', ids: [id] });
  event(chat, { type: 'steered', id }, { type: 'queue', ids: [] }, { type: 'assistant', message: { content: [{ type: 'text', text: 'Before it' }] } }, delta('After'));
  assert.deepStrictEqual(chat.messages[1].blocks.map((b) => [b.type, b.text]), [['text', 'Before it'], ['user', 'and two'], ['text', 'After']]);
  assert.strictEqual(engine.queued(chat.id).length, 0);
  assert.strictEqual(chat.messages.length, 2);
});

test('a message that waits becomes a turn; one dropped after a stop stays for the person', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  await engine.send('two', { chatId: chat.id, when: 'next' });
  await engine.send('three', { chatId: chat.id, when: 'next' });
  const [, two, three] = asked('liveSend').map((p) => p.id);
  event(chat, { type: 'queue', ids: [two, three] });
  event(chat, result(), { type: 'queue', ids: [three] }, { type: 'turn', id: two });
  assert.deepStrictEqual(chat.messages.map((m) => m.text), ['one', undefined, 'two', undefined]);
  engine.stop(chat.id);
  assert.strictEqual(asked('liveInterrupt').length, 1);
  assert.strictEqual(chat.messages[3].status, 'Stopping');
  await engine.send('four', { chatId: chat.id });
  assert.strictEqual(asked('liveSend')[3].when, 'next', 'written after Stop: for afterwards');
  event(chat, result({ subtype: 'interrupted' }), { type: 'queue', ids: [] }, { type: 'turn', id: asked('liveSend')[3].id });
  assert.strictEqual(chat.messages[3].stopped, true);
  assert.ok(!chat.messages[3].failure);
  assert.strictEqual(chat.messages[4].text, 'four');
  await tick(1100);
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => [q.text, q.sent]), [['three', false]]);
  event(chat, result());
  await engine.sendQueued(chat.id, three);
  assert.strictEqual(asked('liveSend')[4].text, 'three');
  assert.strictEqual(asked('liveUnqueue').length, 0, 'nobody else has it');
});

test('one waiting message ends the reply and goes first, the others follow in their order', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  await engine.send('two', { chatId: chat.id });
  await engine.send('three', { chatId: chat.id, when: 'next' });
  await engine.send('four', { chatId: chat.id, when: 'next' });
  const [, two, three, four] = asked('liveSend').map((p) => p.id);
  event(chat, delta('So far'), { type: 'queue', ids: [two, three, four] });
  await Promise.all([engine.interruptWith(chat.id, four), engine.interruptWith(chat.id, four)]);
  assert.deepStrictEqual(asked('liveTakeBack'), [{ chat: chat.id, ids: [four, two, three] }]);
  assert.strictEqual(asked('liveInterrupt').length, 1, 'two clicks are one');
  assert.strictEqual(asked('liveSend').length, 4, 'nothing goes before the reply has ended');
  await engine.send('five', { chatId: chat.id });
  assert.strictEqual(asked('liveSend').length, 4, 'also not what is written meanwhile');
  event(chat, { type: 'queue', ids: [] }, result({ subtype: 'interrupted', result: '' }));
  await tick();
  assert.deepStrictEqual([chat.messages[1].stopped, chat.messages[1].blocks[0].text], [true, 'So far']);
  assert.deepStrictEqual(asked('liveSend').slice(4).map((p) => [p.id, p.text]), [[four, 'four']]);
  event(chat, { type: 'turn', id: four });
  await tick(20);
  assert.deepStrictEqual(asked('liveSend').slice(5).map((p) => [p.text, p.when]), [['two', 'next'], ['three', 'next'], ['five', 'next']]);
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => q.text), ['two', 'three', 'five']);
  event(chat, result());
});

test('a message the reply takes in at that moment is not sent twice, and the reply goes on', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  await engine.send('two', { chatId: chat.id });
  const { id } = asked('liveSend')[1];
  const usual = takeBack;
  takeBack = async () => {
    event(chat, { type: 'steered', id });
    return { ok: true, free: [], taken: [id] };
  };
  await engine.interruptWith(chat.id, id);
  takeBack = usual;
  assert.deepStrictEqual([asked('liveInterrupt').length, engine.queued(chat.id).length], [0, 0]);
  event(chat, result());
  await tick();
  assert.strictEqual(asked('liveSend').length, 2);
});

test('the program ended meanwhile, or does not answer: the message still goes, once', async () => {
  const { store, engine } = await parts;
  const usual = takeBack;
  for (const how of ['ended', 'silent']) {
    const chat = store.createChat();
    calls.length = 0;
    await engine.send('one', { chatId: chat.id });
    await engine.send('two', { chatId: chat.id, when: 'next' });
    const { id } = asked('liveSend')[1];
    takeBack = async () => (how === 'ended' ? { error: 'Nothing is running in this chat.' } : { ok: true });
    await engine.interruptWith(chat.id, id);
    assert.strictEqual(asked('liveInterrupt').length, 1);
    takeBack = usual;
    if (how === 'ended') closed(chat);
    else event(chat, result({ subtype: 'interrupted' }));
    await tick(20);
    assert.deepStrictEqual(asked('liveSend').map((p) => p.text), ['one', 'two', 'two'], how);
    assert.deepStrictEqual(chat.messages.map((m) => m.text), ['one', undefined, 'two', undefined]);
    assert.strictEqual(engine.queued(chat.id).length, 0);
    event(chat, result());
  }
});

test('after the answer: what goes on is said, can be skipped, and a new message does not wait', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  const checking = { type: 'system', subtype: 'status', status: 'notice', checking: true, message: 'Checking the result before you see it · independent critic (round 1 of 2)' };
  const answered = { type: 'assistant', message: { content: [{ type: 'text', text: 'Here it is.' }] } };
  await engine.send('one', { chatId: chat.id });
  event(chat, answered, checking);
  const [, reply] = chat.messages;
  assert.deepStrictEqual([reply.checking.what, reply.notes], ['Checking the result: a helper looks at it', []]);
  event(chat, delta('It was '));
  assert.ok(!reply.checking && !reply.answeredAt, 'it works on what was found');
  event(chat, answered, checking);
  engine.stop(chat.id);
  assert.strictEqual(reply.status, 'Keeping the answer');
  event(chat, result({ subtype: 'interrupted', result: '' }));
  assert.deepStrictEqual([reply.done, reply.stopped, reply.error, reply.notes], [true, false, false, ['The check was skipped.']]);
  await engine.send('two', { chatId: chat.id });
  event(chat, answered, checking);
  await engine.send('three', { chatId: chat.id });
  assert.deepStrictEqual([asked('liveInterrupt').length, asked('liveSend').length], [2, 2]);
  event(chat, result({ subtype: 'interrupted', result: '' }));
  await tick();
  assert.deepStrictEqual([chat.messages[3].stopped, chat.messages[4].text, asked('liveSend').at(-1).text], [false, 'three', 'three']);
  event(chat, result());
});

test('the line under a reply: thinking is only the model, silence has a time', async () => {
  const { workLine, checkWords, foxDoes } = await import('../renderer/js/chat/working.js');
  assert.deepStrictEqual([foxDoes({ words: 'Thinking', act: '' }), foxDoes({ words: '', act: '' }), foxDoes({ words: '', act: '' }, { waits: true }), foxDoes({ words: 'Nothing new since 10:00', act: 'stop' })], ['think', 'use', 'wait', 'wait']);
  const time = () => '14:03';
  const now = 1e6;
  const at = (fields, more) => workLine({ heardAt: now, ...fields }, { now, time, quiet: true, ...more });
  assert.deepStrictEqual(at({}, { empty: true }), { words: 'Thinking', act: '' });
  assert.deepStrictEqual(at({}, { inLine: true }), { words: '', act: '' });
  assert.deepStrictEqual(at({ answeredAt: now }), { words: 'Finishing', act: '' });
  assert.deepStrictEqual(at({ answeredAt: now }, { quiet: false }).words, '');
  assert.match(at({ answeredAt: now }, { agents: [{ running: true, description: 'Read the diff' }] }).words, /A helper goes on: Read the diff/);
  assert.deepStrictEqual(at({ answeredAt: now, checking: { what: 'Checking', at: now } }), { words: 'Checking', act: 'skip' });
  assert.deepStrictEqual(at({ answeredAt: now, checking: { what: 'Checking', at: now - 61000 } }).words, 'Checking, since 14:03');
  assert.deepStrictEqual(at({ slow: true, status: 'Stopping' }).act, 'force');
  assert.deepStrictEqual(at({ heardAt: now - 61000 }), { words: 'Waiting for the model, nothing new since 14:03', act: 'stop' });
  assert.deepStrictEqual(at({ heardAt: now - 61000 }, { inLine: true }), { words: 'Nothing new since 14:03', act: 'stop' });
  assert.deepStrictEqual(at({ heardAt: now - 61000 }, { waits: true, inLine: true }), { words: '', act: '' });
  assert.strictEqual(checkWords('Checking the goal is met · independent audit'), 'Checking that the goal is met: a helper looks at it');
  assert.strictEqual(checkWords('Re-running cargo test before the audit'), 'Checking the result: cargo test runs again');
});

test('taking a message back, also when it was just begun with', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  await engine.send('two', { chatId: chat.id, when: 'next' });
  const { id } = asked('liveSend')[1];
  assert.strictEqual(engine.unqueue(chat.id, id).text, 'two');
  assert.deepStrictEqual(asked('liveUnqueue'), [{ chat: chat.id, id }]);
  event(chat, result(), { type: 'turn', id });
  assert.strictEqual(chat.messages[2].text, 'two', 'the chat shows what the session has');
});

test('questions: kept until they are closed, answered to the process that asked', async () => {
  const { store, engine, bus } = await parts;
  const heard = [];
  const off = bus.on('ask', (id) => heard.push(id));
  const chat = store.createChat();
  await engine.send('push it', { chatId: chat.id });
  run = 7;
  event(chat, use('t1', 'Bash', { command: 'git push' }), { type: 'ask', id: 'a1', kind: 'permission', tool: 'Bash', tool_use_id: 't1', input: { command: 'git push' }, title: 'Run a command', always: null });
  assert.deepStrictEqual([chat.asks[0].run, chat.asks[0].toolUseId, chat.asks[0].warnings], [7, 't1', []]);
  answer = { ok: false, error: 'no' };
  assert.ok((await engine.answer(chat.id, 'a1', { choice: 'deny' })).error);
  assert.strictEqual(chat.asks[0].answering, false);
  answer = {};
  assert.ok((await engine.answer(chat.id, 'a1', { choice: 'deny', note: 'later' })).ok);
  assert.ok((await engine.answer(chat.id, 'a1', { choice: 'allow' })).error, 'once');
  assert.deepStrictEqual(asked('liveAnswer').pop(), { chat: chat.id, run: 7, id: 'a1', choice: 'deny', note: 'later', answers: undefined, text: undefined });
  event(chat, { type: 'ask_closed', id: 'a1', why: 'answered' }, back('t1', 'No', true));
  const tool = chat.messages[1].blocks[0];
  assert.deepStrictEqual([chat.asks.length, tool.status, tool.decision], [0, 'denied', { choice: 'deny', note: 'later' }]);
  event(chat, result({ permission_denials: [{ tool_name: 'Bash', tool_use_id: 't1', tool_input: { command: 'git push' } }] }));
  assert.strictEqual(chat.messages[1].denials[0].decided, true);
  assert.ok(heard.length >= 3 && heard.every((id) => id === chat.id));
  off();
});

test('while the model reads, the reply says how far it is', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('Long question', { chatId: chat.id });
  const said = (...events) => {
    event(chat, ...events);
    return chat.messages.at(-1).status;
  };
  const reading = (read, of) => ({ type: 'reading', read, of });
  assert.strictEqual(said({ type: 'turn', id: chat.messages[0].id }, reading(null, null)), 'Reading your question');
  assert.strictEqual(said(reading(12000, 15600)), 'The model is reading, 76 % done');
  assert.strictEqual(said(reading(15599, 15600)), 'The model is reading, 99 % done');
  assert.strictEqual(said(reading(15600, 15600)), '', 'read: now it thinks');
  assert.strictEqual(said(reading(0, 900)), 'The model is reading, 0 % done');
  assert.strictEqual(said(delta('Here')), '', 'the first word ends it');
  event(chat, result());
  assert.strictEqual(said(reading(1, 2)), '', 'nothing after the end');
});

test('commands are entries of the chat, with what they print', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  const res = await engine.send('/memory', { chatId: chat.id });
  assert.ok(res.command);
  const [entry] = chat.messages;
  assert.deepStrictEqual([entry.role, entry.line, chat.title], ['command', '/memory', '/memory']);
  assert.ok(engine.isRunning(chat.id));
  event(chat, { type: 'output', id: entry.id, markdown: '**a', done: false });
  event(chat, { type: 'progress', id: entry.id, tail: ['one', 'two'] });
  assert.deepStrictEqual(entry.tail, ['one', 'two']);
  event(chat, { type: 'output', id: entry.id, markdown: '**', data: { rows: 1 }, done: true, ok: true });
  assert.deepStrictEqual([entry.markdown, entry.data, entry.done, entry.ok], ['**a**', { rows: 1 }, true, true]);
  assert.ok(!engine.isRunning(chat.id));
  for (const words of ['/home/robin/notes is wrong', '# Title', '#123 is broken', 'a /memory', '/ no']) {
    await engine.send(words, { chatId: chat.id });
    assert.strictEqual(asked('liveSend').pop().text, words, 'a message');
    event(chat, result());
  }
  await engine.send('!dir', { chatId: chat.id });
  await engine.command('#always run the tests', { chatId: chat.id });
  assert.deepStrictEqual(asked('liveCommand').map((c) => c.line), ['/memory', '!dir', '#always run the tests']);
  // A skill begins a turn: the command stands for what was said.
  await engine.send('/release-notes for May', { chatId: chat.id });
  const { id } = asked('liveCommand').pop();
  const before = chat.messages.length;
  event(chat, { type: 'output', id, markdown: '', done: true, ok: true }, { type: 'turn', id }, delta('Here'));
  assert.deepStrictEqual(chat.messages.slice(before).map((m) => m.role), ['assistant']);
});

test('how a background command ended stays with its step when the program is gone', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const start = (id, command) => ({ type: 'assistant', message: { content: [{ type: 'tool_use', id, name: 'Bash', input: { command, run_in_background: true } }] } });
  const answer = (toolId, content) => ({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: toolId, content }] } });
  const task = (id, command, status) => ({ id, command, status, started_at: '2026-03-04T10:00:00Z', ended_at: status === 'running' ? null : '2026-03-04T10:00:05Z', tail: '' });
  event(chat, { type: 'ready', protocol: 1, session_id: 's' }, start('a', 'one'), answer('a', 'Started in the background: bg_1'), start('b', 'two'), answer('b', 'Started in the background: bg_2'));
  event(chat, { type: 'state', tasks: [task('bg_1', 'one', 'exited 2'), task('bg_2', 'two', 'running')] });
  const jobs = () => chat.messages.at(-1).blocks.filter((b) => b.type === 'tool').map((b) => (b.job ? [b.job.status, b.job.exit, b.job.ms] : null));
  assert.deepStrictEqual(jobs(), [['error', 2, 5000], null]);
  closed(chat);
  assert.deepStrictEqual(jobs(), [['error', 2, 5000], ['ended', null, null]]);
});

test('a background command that is over before its step has a result says at once how it ended', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const task = { id: 'bg_1', command: 'one', status: 'exited 2', started_at: '2026-03-04T10:00:00Z', ended_at: '2026-03-04T10:00:01Z', tail: '' };
  event(chat, { type: 'ready', protocol: 1, session_id: 's' }, use('a', 'Bash', { command: 'one', run_in_background: true }), { type: 'state', tasks: [task] });
  const step = () => chat.messages.at(-1).blocks.find((b) => b.type === 'tool');
  assert.strictEqual(step().job, undefined);
  event(chat, back('a', 'Started in the background: bg_1'));
  assert.deepStrictEqual(step().job, { status: 'error', exit: 2, ms: 1000 });
});

test('state: what the session says of itself, and what the person chose', async () => {
  const { store, engine } = await parts;
  store.setPermissionMode('default');
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  assert.strictEqual(asked('liveSend')[0].mode, 'default');
  event(chat, { type: 'ready', protocol: 1, session_id: 's' }, { type: 'state', mode: 'default', model: 'm1', effort: null, context: { used: 5, window: 10 }, todos: [{ content: 'x', status: 'pending' }], tasks: [{ id: 'b1', command: 'x', status: 'running', tail: 'a\nb' }], title: 'A better name', trust: 'restricted' });
  assert.deepStrictEqual([chat.live.status, chat.live.context.used, chat.live.tasks[0].tail, chat.title, chat.untrusted], ['ready', 5, ['a', 'b'], 'A better name', true]);
  store.setPermissionMode('plan');
  assert.deepStrictEqual(asked('liveSet').pop(), { chat: chat.id, mode: 'plan' });
  event(chat, { type: 'state', mode: 'default', model: 'm1' });
  assert.strictEqual(store.state.permissionMode, 'plan', 'an older line does not undo it');
  event(chat, { type: 'state', mode: 'plan', model: 'm1' });
  // The person approved the plan: the session goes on in another mode.
  event(chat, { type: 'state', mode: 'acceptEdits', model: 'm2', trust: 'trusted' });
  assert.deepStrictEqual([store.state.permissionMode, chat.settings.model, chat.untrusted], ['acceptEdits', 'm2', false]);
  assert.strictEqual(asked('liveSet').length, 1, 'and is not told so again');
  // The default model again: what the configuration names is not a choice.
  store.setModel({ model: null });
  assert.strictEqual(asked('liveSet').pop().model, null);
  event(chat, { type: 'state', model: 'm1' });
  assert.strictEqual(chat.settings.model, null);
  store.updateChat(chat.id, { title: 'Mine' });
  event(chat, { type: 'state', title: 'Another' });
  assert.strictEqual(chat.title, 'Mine');
});

test('mode and model belong to a chat; a new one gets the last chosen', async () => {
  const { store, engine } = await parts;
  store.setPermissionMode('default');
  const one = store.createChat();
  await engine.send('a', { chatId: one.id });
  store.startNewChat();
  store.setPermissionMode('bypassPermissions');
  const two = store.createChat();
  await engine.send('b', { chatId: two.id });
  assert.strictEqual(asked('liveSet').length, 0);
  store.openChat(one.id);
  assert.strictEqual(store.state.permissionMode, 'default');
  assert.strictEqual(asked('liveSet').length, 0, 'looking changes nothing');
  store.openChat(two.id);
  assert.strictEqual(store.state.permissionMode, 'bypassPermissions');
});

test('views, progress and helpers', async () => {
  const { store, engine, bus } = await parts;
  const views = [];
  const off = bus.on('view', (v) => views.push(v));
  const chat = store.createChat();
  await engine.send('look', { chatId: chat.id });
  event(chat, use('t1', 'Computer'), { type: 'progress', tool_use_id: 't1', tail: ['50 %'] }, { type: 'view', source: 'computer', tool_use_id: 't1', path: '/v.png', width: 4, height: 3, pointer: [1, 2], what: 'Click' });
  const tool = chat.messages[1].blocks[0];
  assert.deepStrictEqual([tool.tail, tool.views.length, tool.views[0].pointer], [['50 %'], 1, [1, 2]]);
  assert.deepStrictEqual([views[0].toolId, views[0].msg, views[0].view.path], ['t1', chat.messages[1], '/v.png']);
  event(chat, back('t1', 'ok'), { type: 'agent', id: 'g1', parent_id: null, kind: 'start', agent_type: 'Explore', description: 'Find it', model: 'm' }, { type: 'agent', id: 'g1', kind: 'activity', doing: 'Reading', tokens: 12 });
  assert.ok(!tool.tail);
  assert.deepStrictEqual([chat.live.agents[0].type, chat.live.agents[0].doing, chat.live.agents[0].running], ['Explore', 'Reading', true]);
  event(chat, { type: 'agent', id: 'g1', kind: 'end', summary: 'Found', duration_ms: 9 });
  assert.deepStrictEqual([chat.live.agents[0].description, chat.live.agents[0].summary, chat.live.agents[0].running], ['Find it', 'Found', false]);
  off();
});

test('the first state is where it starts; a mode that is not possible here is not shown as if it were', async () => {
  const { store, engine } = await parts;
  store.setPermissionMode('default');
  store.setModel({ model: null });
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const ready = { type: 'ready', protocol: 1, session_id: 's' };
  event(chat, ready, { type: 'state', session_id: 's', mode: 'default', model: 'm1' }, result());
  // Another process, and another default model since.
  event(chat, ready, { type: 'state', session_id: 's', mode: 'default', model: 'm2' });
  assert.strictEqual(chat.settings.model, null, 'nobody chose it');
  store.setPermissionMode('plan');
  event(chat, { type: 'state', session_id: 's', mode: 'default', model: 'm2' });
  await tick(1600);
  assert.strictEqual(store.state.permissionMode, 'default', 'it is what the session says it is');
});

test('nothing said yet: no session to go on with; /clear begins another', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('/memory', { chatId: chat.id });
  event(chat, { type: 'ready', protocol: 1, session_id: 's1' }, { type: 'state', session_id: 's1' }, { type: 'output', id: chat.messages[0].id, markdown: '', done: true, ok: true });
  assert.strictEqual(chat.sessionId, null);
  await engine.send('hi', { chatId: chat.id });
  event(chat, { type: 'turn', id: asked('liveSend')[0].id }, result({ session_id: 's1' }));
  assert.strictEqual(chat.sessionId, 's1');
  event(chat, { type: 'state', session_id: 's2' });
  assert.strictEqual(chat.sessionId, null);
  event(chat, { type: 'turn', id: null, why: 'x' });
  assert.strictEqual(chat.sessionId, 's2');
});

test('a notice stands under the reply; a helper shows what it does and did', async () => {
  const { store, engine } = await parts;
  const { messagesFromCli } = await import('../renderer/js/chat/saved.js');
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  event(chat, result(), { type: 'system', subtype: 'status', status: 'notice', message: 'The mode is unchanged' });
  assert.deepStrictEqual(chat.messages[1].notes, ['The mode is unchanged']);
  event(chat, { type: 'agent', id: 'g', kind: 'activity', what: 'tool_start', name: 'Read', now: 'a.txt' });
  assert.strictEqual(chat.live.agents[0].doing, 'Read a.txt');
  event(chat, { type: 'state', agents: [{ id: 'g', status: 'interrupted' }] });
  assert.strictEqual(chat.live.agents[0].running, false);
  const [said, did] = messagesFromCli({ prompt: 'Look', report: 'Found', entries: [{ kind: 'tool', name: 'Read', text: 'a.txt', input: { file_path: 'a.txt' } }, { kind: 'tool_result', name: 'Read', text: 'x', is_error: true }, { kind: 'notice', text: 'n' }] });
  assert.strictEqual(said.text, 'Look');
  assert.deepStrictEqual(did.blocks.map((b) => [b.type, b.status, b.result || b.text]), [['tool', 'error', 'x'], ['text', undefined, 'Found']]);
});

test('what the agents write to each other: live and from the files the same, named by the helpers the chat lists', async () => {
  const { store, engine, bus } = await parts;
  const { nameWords, peopleOf, wordLine, wordsIn, wordsOf, wordsSum, wordsWith } = await import('../renderer/js/chat/words.js');
  const { describeStep, summarize } = await import('../renderer/js/chat/tools.js');
  const { chatId } = await engine.send('settle it');
  const chat = store.state.chats[chatId];
  const seen = [];
  const off = bus.on('words', () => seen.push(1));
  const word = (id, from, to, text, more = {}) => ({ type: 'word', id, from, to, all: false, first: false, text, at: new Date().toISOString(), ...more });
  const [one, two] = ['s-sub-1', 's-sub-2'];
  const lines = [word('w1', two, [one], 'What is\nthe field called?'), word('w1', one, [null], 'Do you know?'), word('c1', null, [one], 'It is called startsAt.')];
  const at = (message) => ({ type: 'system', subtype: 'status', status: 'notice', message });
  event(chat, { type: 'state', agents: [{ id: one, called: 'h1', description: 'write the client', status: 'running' }, { id: two, called: 'h2', description: 'write the server', status: 'running' }] },
    { type: 'turn', id: chat.messages[0].id },
    { type: 'user', message: { said: '', content: [{ type: 'text', text: '<agent-word from="h1 «write the client»">\nDo you know?\n</agent-word>' }] } },
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'c1', name: 'Tell', input: { to: 'h1', text: 'It is called startsAt.' } }] } },
    ...lines, { type: 'word', id: 'w1', from: two, unread_by: [one] }, { type: 'word', id: 'gone', from: one, unread_by: [one] }, word('w4', one, [], '  '),
    at('h1 «write the client» ▸ Do you know?'), at('Something else'));
  assert.strictEqual(seen.length, 4);
  // Read from the files as well: nothing stands there twice.
  event(chat, ...lines);
  off();
  const words = wordsOf(chat);
  assert.deepStrictEqual(words.map((w) => [w.id, w.from, w.to.join(), w.unread.join()]), [['w1', two, one, one], ['w1', one, 'main', ''], ['c1', 'main', one, '']]);
  assert.deepStrictEqual(peopleOf(chat, words).map((p) => p.title), ['Meccha', 'write the client', 'write the server']);
  assert.deepStrictEqual(wordsWith(words, two).map((w) => w.id), ['w1']);
  assert.deepStrictEqual([wordsSum(words), wordsSum(words.slice(0, 1))], ['3 messages between Meccha and 2 helpers', '1 message between 2 helpers']);
  const msg = chat.messages.at(-1);
  assert.strictEqual(wordsIn(chat, msg).length, 3);
  assert.ok(!store.changes().chats[chatId].includes('startsAt.","unread'), 'the program keeps them, not the app');
  // In the reply they are steps, named as the person knows them; the notes do not say it again.
  assert.deepStrictEqual(msg.notes, ['Something else']);
  nameWords(chat, msg);
  assert.deepStrictEqual(msg.blocks.map((b) => { const { done, target } = describeStep(b); return `${done} ${target}`; }), ['Read from “write the client”: Do you know?', 'Wrote to “write the client”: It is called startsAt.']);
  assert.strictEqual(summarize(msg.blocks).lead, 'Read 1 message, wrote 1 message');
  assert.deepStrictEqual(msg.blocks.map((b) => wordLine(b).who), ['From “write the client”', 'To “write the client”']);
  // Seen from the helper's own session it is the other way round.
  const own = { helper: one, parent: chat, messages: [] };
  const its = [{ type: 'word', name: 'main', what: '', text: 'It is called startsAt.' }, { type: 'tool', id: 'w1', name: 'Tell', status: 'ok', input: { to: 'main', text: 'Do you know?' } }];
  nameWords(own, { blocks: its });
  assert.deepStrictEqual(its.map((b) => wordLine(b).who), ['From Meccha', 'To Meccha']);
  // Two with the same work are told apart, and only they.
  chat.live.agents = chat.live.agents.map((a) => ({ ...a, description: 'write the client' }));
  assert.deepStrictEqual(peopleOf(chat, words).map((p) => p.title), ['Meccha', 'write the client (helper 1)', 'write the client (helper 2)']);
  event(chat, result());
});

test('a chat that is opened again shows the helpers and what they wrote, from its files', async () => {
  const { store, engine } = await parts;
  const { wordsIn } = await import('../renderer/js/chat/words.js');
  const time = (s) => Date.parse('2026-01-01T10:00:00Z') + s * 1000;
  const chat = store.createChat({ sessionId: 'kept', messages: [
    { role: 'user', text: 'first', attachments: [], at: time(0) }, { role: 'assistant', done: true, blocks: [{ type: 'tool', id: 'a', name: 'Agent', status: 'ok', input: {} }], notes: [], startedAt: time(0) },
    { role: 'user', text: 'second', attachments: [], at: time(60) }, { role: 'assistant', done: true, blocks: [], notes: [], startedAt: time(60) },
  ] });
  const before = globalThis.window.meccha.liveGet;
  const asked = [];
  globalThis.window.meccha.liveGet = async ({ what }) => {
    asked.push(what);
    return { ok: true, data: what === 'agents' ? [{ id: 'h', called: 'h1', description: 'count', status: 'done' }] : [30, 90, 10].map((s) => ({ id: `w${s}`, from: 'h', to: [null], text: `${s}`, at: new Date(time(s)).toISOString() })) };
  };
  await engine.readHelpers(chat);
  await engine.readHelpers(chat);
  globalThis.window.meccha.liveGet = before;
  assert.deepStrictEqual(asked, ['agents', 'words']);
  assert.deepStrictEqual([1, 3].map((i) => wordsIn(chat, chat.messages[i]).map((w) => w.text)), [['10', '30'], ['90']]);
  assert.strictEqual(chat.live.agents[0].called, 'h1');
});

test('Meccha may begin by itself, and a prompt can come back into the box', async () => {
  const { store, engine, bus } = await parts;
  const drafts = [];
  const off = bus.on('draft', (d) => drafts.push(d));
  const chat = store.createChat();
  await engine.send('first', { chatId: chat.id });
  event(chat, result(), { type: 'turn', id: null, why: 'A helper reported' }, delta('It says'), result());
  assert.deepStrictEqual(chat.messages.map((m) => m.role), ['user', 'assistant', 'assistant']);
  assert.strictEqual(chat.messages[2].why, 'A helper reported');
  await engine.send('second', { chatId: chat.id });
  event(chat, result(), { type: 'draft', text: 'second' });
  assert.deepStrictEqual(drafts, [{ chatId: chat.id, text: 'second' }]);
  assert.strictEqual(chat.messages.length, 3);
  off();
});

test('a process that ends takes only its own with it', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('one', { chatId: chat.id });
  event(chat, { type: 'ready', protocol: 1, session_id: 's' }, result());
  // Closed for being idle, at the moment the next message is on its way to a new one.
  run = 2;
  const sending = engine.send('two', { chatId: chat.id });
  listeners.closed({ chat: chat.id, run: 1, why: 'idle', code: 0 });
  await sending;
  assert.ok(engine.isRunning(chat.id) && !chat.messages[3].done);
  event(chat, { type: 'ready', protocol: 1, session_id: 's' }, delta('Yes'));
  await engine.send('three', { chatId: chat.id, when: 'next' });
  event(chat, { type: 'ask', id: 'a1', kind: 'permission', tool: 'Bash' });
  closed(chat, { code: 3 });
  assert.strictEqual(chat.messages[3].failure.title, 'Meccha stopped unexpectedly');
  assert.deepStrictEqual([chat.asks.length, chat.live.status, engine.queued(chat.id)[0].sent], [0, 'closed', false]);
  assert.strictEqual(chat.sessionId, 's', 'the next message goes on from there');
});

test('a key that a command asks for is kept nowhere', async () => {
  const { store, engine } = await parts;
  const { noticeForAsk } = await import('../renderer/js/notify.js');
  const chat = store.createChat();
  await engine.send('/key', { chatId: chat.id });
  event(chat, { type: 'ask', id: 'a1', kind: 'input', prompt: 'Your key', secret: true });
  assert.deepStrictEqual([chat.asks[0].prompt, chat.asks[0].secret, noticeForAsk(chat, chat.asks[0]).body], ['Your key', true, 'Your key']);
  answer = { ok: false, error: 'no' };
  await engine.answer(chat.id, 'a1', { text: 'secret-0815' });
  answer = {};
  await engine.answer(chat.id, 'a1', { text: 'secret-0815' });
  assert.strictEqual(asked('liveAnswer').pop().text, 'secret-0815');
  assert.ok(!JSON.stringify(store.state).includes('secret-0815'));
  event(chat, { type: 'ask_closed', id: 'a1', why: 'answered' });
  assert.ok(!JSON.stringify([store.state, store.changes()]).includes('secret-0815'));
});

test('failures: refused start, error result, lost session, crash', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat({ sessionId: 'gone' });
  answer = { ok: false, run: undefined, error: 'x', failure: { title: 'No model is connected yet', detail: 'd', action: 'settings.open' } };
  await engine.send('hi', { chatId: chat.id });
  assert.strictEqual(chat.messages[1].failure.action, 'settings.open');
  assert.ok(chat.messages[1].done && !engine.isRunning(chat.id));
  answer = {};
  await engine.send('hi', { chatId: chat.id });
  listeners.stderr({ chat: chat.id, run, line: "\u001b[31m✗\u001b[0m Session 'gone' was not found" });
  closed(chat);
  assert.strictEqual(chat.messages[3].failure.title, 'Meccha no longer remembers this chat');
  assert.strictEqual(chat.sessionId, null);
  run = 2;
  await engine.send('hi', { chatId: chat.id });
  event(chat, delta('Half'), result({ is_error: true, subtype: 'error_during_execution', result: 'Half\n\n[Provider error: HTTP 500: {}]' }));
  assert.strictEqual(chat.messages[5].failure.title, 'The model server has a problem');
  assert.strictEqual(chat.messages[5].blocks[0].text, 'Half');
  await engine.send('hi', { chatId: chat.id });
  closed(chat, { code: null, signal: 'SIGSEGV' });
  assert.strictEqual(chat.messages[7].failure.raw, 'SIGSEGV');
});

test('a chat deleted while it works is closed and says nothing', async () => {
  const { store, engine, bus } = await parts;
  const chat = store.createChat();
  let finished = 0;
  const off = bus.on('finished', () => { finished += 1; });
  await engine.send('hi', { chatId: chat.id });
  event(chat, { type: 'ask', id: 'a1', kind: 'permission', tool: 'Bash' });
  store.removeChat(chat.id);
  assert.deepStrictEqual(asked('liveClose'), [{ chat: chat.id }]);
  event(chat, delta('late'));
  closed(chat, { why: 'stopped' });
  assert.strictEqual(finished, 0);
  assert.deepStrictEqual([chat.messages[1].done, chat.asks.length, chat.live.status], [true, 0, 'closed'], 'whole again if it is brought back');
  off();
});

test('the CLI speaks to a terminal: those lines do not reach the reply', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  for (const line of ['! 1 action was not allowed: npm test', 'This is a restricted folder: hooks are off', 'A real warning', 'A real warning']) listeners.stderr({ chat: chat.id, run, line });
  assert.deepStrictEqual(chat.messages[1].notes, ['A real warning']);
  assert.strictEqual(chat.untrusted, true);
});

test('thinking knows how long it took, also after the whole message came', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const think = (thinking) => ({ type: 'stream_event', event: { delta: { type: 'thinking_delta', thinking } } });
  event(chat, think('Hm'));
  const msg = chat.messages[1];
  assert.ok(msg.blocks[0].startedAt && !msg.blocks[0].endedAt);
  await new Promise((r) => setTimeout(r, 30));
  event(chat, think(' so'), delta('Yes'));
  const took = msg.blocks[0].endedAt - msg.blocks[0].startedAt;
  assert.ok(took >= 25, `${took} ms`);
  event(chat, { type: 'assistant', message: { content: [{ type: 'thinking', thinking: 'Hm so' }, { type: 'text', text: 'Yes' }] } });
  assert.deepStrictEqual(msg.blocks.map((b) => [b.type, !!b.live]), [['thinking', false], ['text', false]]);
  assert.strictEqual(msg.blocks[0].endedAt - msg.blocks[0].startedAt, took);
  // The connection broke in the middle: the answer starts over.
  event(chat, think('Again'), delta('Half'), { type: 'system', subtype: 'api_retry', attempt: 1, error: 'x', discarded_partial: true }, think('Anew'));
  assert.strictEqual(msg.blocks.length, 3);
  assert.strictEqual(msg.blocks[2].text, 'Anew');
  event(chat, result());
  assert.ok(msg.blocks[2].endedAt);
});

test('only helpers that still work are counted', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('hi', { chatId: chat.id });
  const msg = chat.messages[1];
  const state = (agent_id, name) => ({ type: 'system', subtype: 'subagent_state', agent_id, state: name, position: 1 });
  const call = (toolId, name, input = {}) => ({ type: 'assistant', message: { content: [{ type: 'tool_use', id: toolId, name, input }] } });
  const answer = (toolId, content) => ({ type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: toolId, content }] } });
  event(chat, call('a', 'Agent'), state('s-sub-1', 'running'), state('s-sub-1-sub-7', 'running'), state('s-sub-2', 'queued'), state('s-sub-3', 'running'), state('s-sub-10', 'running'));
  assert.strictEqual(Object.keys(msg.agents).length, 5);
  event(chat, answer('a', 'The report.\n\n[agent_id: s-sub-1]\n[took 8 s]'));
  assert.deepStrictEqual(Object.keys(msg.agents), ['s-sub-2', 's-sub-3', 's-sub-10'], 'with its own helpers, and none that only looks alike');
  event(chat, call('b', 'Agent'), answer('b', 'Started background agent s-sub-2 (x). Its report will arrive as an <agent-report id="s-sub-2"> message.\n\n[agent_id: s-sub-2]'));
  assert.ok('s-sub-2' in msg.agents);
  event(chat, call('c', 'AgentWait'), answer('c', '<agent-report id="s-sub-2" type="x" status="done">\nok\n</agent-report>'));
  event(chat, call('d', 'TaskStop', { task_id: 's-sub-3' }), answer('d', 'Stopped'));
  assert.deepStrictEqual(Object.keys(msg.agents), ['s-sub-10']);
  event(chat, result());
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

test('a long chat is written out with pauses, and nothing is lost when the window closes in one', async () => {
  const { store } = await parts;
  const long = { id: 'long', workspace: '/a', title: 'A "long" one', updatedAt: 5, queue: [], messages: [
    { role: 'user', id: 'u', text: 'Go', attachments: [] },
    { role: 'assistant', done: true, notes: [], blocks: Array.from({ length: 45 }, (_, i) => ({ type: 'text', text: `part ${i}\n` })) },
    { role: 'assistant', done: true, notes: [], blocks: [] },
  ] };
  stored = JSON.stringify({ workspaces: [{ path: '/a' }], activeWorkspace: '/a', activeChat: { '/a': 'long' }, chats: { long } });
  await store.loadState();
  stored = null;
  const chat = store.state.chats.long;
  const { asks, live, words, ...kept } = chat;
  store.persist('long');
  assert.deepStrictEqual(JSON.parse(store.changes().chats.long), JSON.parse(JSON.stringify(kept)));
  // Each look at the clock is later by more than a pause is long.
  const real = performance.now;
  let clock = real.call(performance);
  performance.now = () => (clock += 10);
  try {
    const before = saves.length;
    store.persist('long');
    await new Promise((done) => setTimeout(done, 352));
    assert.strictEqual(saves.length, before, 'it is still being written out');
    assert.ok('long' in store.changes().chats, 'closing now saves it whole');
    for (let i = 0; i < 100 && saves.length === before; i += 1) await new Promise((done) => setTimeout(done, 5));
    assert.deepStrictEqual(JSON.parse(saves.at(-1).chats.long).messages, chat.messages);
  } finally {
    performance.now = real;
  }
});

test('notices say what the person would come back for', async () => {
  const { noticeFor, noticeForAsk, plain } = await import('../renderer/js/notify.js');
  const chat = { title: 'Fix dates' };
  const text = (t) => ({ type: 'text', text: t });
  assert.deepStrictEqual(noticeFor(chat, { blocks: [text('## Done\n- **12** tests in `dates.ts` pass, see [log](x)')] }), { title: 'Fix dates', body: 'Done 12 tests in dates.ts pass, see log' });
  assert.strictEqual(noticeFor(chat, { blocks: [], denials: [{ tool: 'Bash', summary: 'npm test' }] }).body, 'Needs your yes: npm test');
  assert.match(noticeFor(chat, { blocks: [], failure: { title: 'The key was refused', detail: 'Check it.' } }).body, /^The key was refused\. Check it/);
  assert.strictEqual(noticeFor(chat, { blocks: [], stopped: true }), null);
  assert.strictEqual(noticeFor(chat, { blocks: [text('Fine')], denials: [{ tool: 'Bash', summary: 'x', decided: true }] }).body, 'Fine', 'the person said no: no news');
  assert.strictEqual(noticeForAsk(chat, { kind: 'permission', tool: 'Bash', input: { command: 'npm test' } }).body, 'Needs your yes: npm test');
  assert.strictEqual(noticeForAsk(chat, { kind: 'question', questions: [{ question: 'Which boat?' }] }).body, 'Which boat?');
  assert.strictEqual(plain('snake_case_name stays', 100), 'snake_case_name stays');
  assert.ok(plain('word '.repeat(100)).length <= 161);
});

test('a reply that the app itself ended is stopped, not crashed, and what waited stays', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('first', { chatId: chat.id });
  await engine.send('later', { chatId: chat.id, when: 'next' });
  closed(chat, { why: 'stopped' });
  const msg = chat.messages.at(-1);
  assert.strictEqual(msg.stopped, true);
  assert.ok(!msg.error && !msg.failure);
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => [q.text, q.sent]), [['later', false]]);
});

test('what belongs to a process is not saved, and an unfinished command is over after a start', async () => {
  const { store, engine } = await parts;
  const chat = store.createChat();
  await engine.send('/memory', { chatId: chat.id });
  event(chat, { type: 'ask', id: 'a1', kind: 'question', questions: [{ question: 'Which?' }] });
  const saved = JSON.parse(store.changes().chats[chat.id]);
  for (const name of ['asks', 'live', 'run']) assert.ok(!(name in saved), name);
  const again = store.migrate({ view: 'terminal', prefs: { theme: 'dark', terminalFontSize: 15 }, chats: { [chat.id]: { ...saved, queue: [{ id: 'q', text: 'x', sent: true, allowedTools: ['Bash(x)'], next: true }] } } });
  assert.deepStrictEqual([again.chats[chat.id].messages[0].done, again.chats[chat.id].messages[0].ok, 'view' in again], [true, false, false]);
  assert.deepStrictEqual([again.prefs.theme, 'terminalFontSize' in again.prefs], ['dark', false]);
  assert.deepStrictEqual(again.chats[chat.id].queue, [{ when: 'next', id: 'q', text: 'x', sent: false }]);
});

test('a look says where Meccha works; what a later line leaves out is as before', async () => {
  const { store, engine } = await parts;
  answer = {};
  const { chatId } = await engine.send('book it');
  const chat = store.state.chats[chatId];
  const see = (fields) => ({ type: 'view', source: 'computer', tool_use_id: 'see', ...fields });
  event(chat, use('see', 'Computer'), see({ path: '/p/1.png', width: 800, height: 600, app: 'Calendar', window: 'w7', click: true, pointer: [4, 5] }), see({ path: null, wait: 'window' }), see({ path: null, wait: 'what is this' }));
  const views = chat.messages.at(-1).blocks.find((b) => b.id === 'see').views;
  assert.deepStrictEqual(views.map((v) => [v.path, v.width, v.app, v.window, v.click, v.wait]), [['/p/1.png', 800, 'Calendar', 'w7', true, ''], ['/p/1.png', 800, 'Calendar', 'w7', false, 'window'], ['/p/1.png', 800, 'Calendar', 'w7', false, '']]);
  event(chat, { type: 'ask', id: 'a1', kind: 'permission', about: 'mouse', app: 'Calendar', reason: 'To drag it' });
  assert.deepStrictEqual([chat.asks[0].about, chat.asks[0].app, chat.asks[0].reason], ['mouse', 'Calendar', 'To drag it']);
});

test('a search that is told of before its step is there once, with its results', async () => {
  const { store, engine } = await parts;
  const { webOf } = await import('../renderer/js/chat/web.js');
  answer = {};
  const { chatId } = await engine.send('look it up');
  const chat = store.state.chats[chatId];
  const web = (state, fields = {}) => ({ type: 'web', id: 'w1', tool_use_id: 'look', kind: 'search', query: 'harbor hours', state, ...fields });
  event(chat, web('asked'));
  assert.deepStrictEqual(webOf(chat).items.map((it) => [it.id, it.live]), [['w1', true]], 'it is seen at once');
  event(chat, use('look', 'WebSearch'), web('found', { place: 'A', results: [{ title: 'Hours', url: 'https://example.org/1', text: 'nine' }] }), web('done', { results: null }));
  assert.deepStrictEqual(webOf(chat).items.map((it) => [it.id, it.state, it.results.length]), [['w1', 'done', 1]]);
});

test('what waits is counted once, although every session tells of all of it', async () => {
  const { store, engine } = await parts;
  const { needsCount } = await import('../renderer/js/activity.js');
  const one = store.state.chats[(await engine.send('a', { chatId: store.createChat().id })).chatId];
  const two = store.state.chats[(await engine.send('b', { chatId: store.createChat().id })).chatId];
  event(one, { type: 'state', needs: 3 });
  event(two, { type: 'state', needs: 3 }, { type: 'ask', id: 'a1', kind: 'question' });
  assert.strictEqual(needsCount([one, two]), 3);
  closed(one);
  closed(two);
  assert.strictEqual(needsCount([one, two]), 0);
  assert.strictEqual(needsCount([]), 0);
});

test('a message that never reached the model is a draft again, and no part of the chat', async () => {
  const { store, engine, bus } = await parts;
  const drafts = [];
  const off = bus.on('draft', (d) => drafts.push(d.text));
  for (const lines of [[{ type: 'draft', text: 'clearer words' }], []]) {
    const { chatId } = await engine.send('some words');
    const chat = store.state.chats[chatId];
    event(chat, { type: 'turn', id: chat.messages[0].id }, ...lines, result({ subtype: 'not_sent', result: '' }));
    assert.deepStrictEqual(chat.messages, []);
    assert.ok(!engine.isRunning(chatId));
    delete store.state.chats[chatId];
    store.state.activeChat = {};
  }
  // Two that had become one prompt come back as one.
  const { chatId } = await engine.send('some words');
  const chat = store.state.chats[chatId];
  await engine.send('and more', { chatId, when: 'next' });
  event(chat, { type: 'turn', id: chat.messages[0].id }, { type: 'steered', id: chat.queue[0].id }, { type: 'draft', text: 'some words\n\nand more' }, result({ subtype: 'not_sent', result: '' }));
  assert.deepStrictEqual([chat.messages, chat.queue], [[], []]);
  off();
  assert.deepStrictEqual(drafts, ['clearer words', 'some words', 'some words\n\nand more']);
});

test('what comes back into the message box has its files, not their names in the text', async () => {
  const { store, engine, bus } = await parts;
  const drafts = [];
  const off = bus.on('draft', (d) => drafts.push([d.text, (d.files || []).map((f) => f.path)]));
  const file = (path) => ({ path, name: path.split('/').pop(), kind: 'file' });
  const [sea, boats, notes] = ['/work/sea.png', '/else/two boats.txt', '/work/notes.txt'].map(file);
  const back = async (text, messages) => {
    const [first, second] = messages;
    const { chatId } = await engine.send(first.text, { attachments: first.files });
    const chat = store.state.chats[chatId];
    if (second) await engine.send(second.text, { chatId, when: 'next', attachments: second.files });
    event(chat, { type: 'turn', id: chat.messages[0].id }, ...(second ? [{ type: 'steered', id: chat.queue[0].id }] : []), ...(text === null ? [] : [{ type: 'draft', text }]), result({ subtype: 'not_sent', result: '' }));
    assert.deepStrictEqual([chat.messages, chat.queue || []], [[], []], text);
    delete store.state.chats[chatId];
    store.state.activeChat = {};
    return drafts.pop();
  };
  const both = [sea.path, boats.path];
  assert.deepStrictEqual(await back('look at these\n@sea.png "/else/two boats.txt"', [{ text: 'look at these', files: [sea, boats] }]), ['look at these', both]);
  assert.deepStrictEqual(await back('@sea.png', [{ text: '', files: [sea] }]), ['', [sea.path]]);
  assert.deepStrictEqual(await back('one\n@sea.png\n\nand two\n@notes.txt', [{ text: 'one', files: [sea] }, { text: 'and two', files: [notes] }]), ['one\n\nand two', [sea.path, notes.path]]);
  assert.deepStrictEqual(await back(null, [{ text: 'an older program', files: [sea] }]), ['an older program', [sea.path]]);
  // Words nobody here knows are not taken away.
  assert.deepStrictEqual(await back('look\n@sea.png\nand a line more', [{ text: 'look', files: [sea] }]), ['look\n@sea.png\nand a line more', []]);
  off();
});
