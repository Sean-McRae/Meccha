'use strict';

// Voice mode in the window: what the session tells of it, without a session.

const { test, beforeEach } = require('node:test');
const assert = require('node:assert');

const listeners = {};
const calls = [];
let answer = {};
const hear = (name) => (cb) => { listeners[name] = cb; };
globalThis.document = { addEventListener() {}, documentElement: { dataset: {} } };
globalThis.window = {
  addEventListener() {},
  meccha: {
    initial: { platform: 'linux', prefs: {} },
    ...Object.fromEntries(['liveOpen', 'liveAhead', 'liveSend', 'liveInterrupt', 'liveTalk', 'liveCamera', 'liveUnwatch', 'liveUnqueue', 'liveClose'].map((name) => [name, async (p) => { calls.push([name, p]); return { ok: true, run: 1, full: true, ...answer }; }])),
    onLiveEvent: hear('event'),
    onLiveStderr: hear('stderr'),
    onLiveClosed: hear('closed'),
    sessionsList: async () => ({ ok: true, sessions: [] }),
    storeSave: async () => ({ ok: true, missing: [] }),
    voiceStatus: async () => ({ ready: true, state: 'ready' }),
    notify: async () => {},
  },
};

const parts = (async () => {
  const store = await import('../renderer/js/state.js');
  const engine = await import('../renderer/js/chat/engine.js');
  const bus = await import('../renderer/js/bus.js');
  const mode = await import('../renderer/js/talk.js');
  engine.installEngine();
  mode.installTalkEvents();
  return { store, engine, bus, ...mode };
})();

const tells = (chat, ...events) => listeners.event({ chat: chat.id, run: 1, events });
const orders = () => calls.filter(([n]) => n === 'liveTalk').map(([, p]) => p.do);

/** A chat that talks. */
async function talking() {
  const m = await parts;
  assert.strictEqual(await m.startTalk(), null);
  const chat = m.talkChat();
  return { ...m, chat, say: (event) => tells(chat, { type: 'talk', id: m.talk.id, event }) };
}

beforeEach(async () => {
  const { store, talk } = await parts;
  if (talk.on) listeners.closed({ chat: talk.chatId, run: 1, why: 'crash', code: 1, signal: null, error: null });
  assert.strictEqual(talk.on, false, 'it is over when its program is gone');
  answer = {};
  Object.assign(store.state, store.migrate({ workspaces: [{ path: '/a', name: 'a' }] }));
  calls.length = 0;
});

test('it is the session of the chat that listens and speaks, with the mode and the rights of that chat', async () => {
  const { chat, talk, startTalk } = await talking();
  const [[name, p]] = calls.filter(([n]) => n === 'liveTalk');
  assert.deepStrictEqual([name, p.chat, p.cwd, p.do, p.hands, p.talk], ['liveTalk', chat.id, '/a', 'start', 'free', talk.id]);
  assert.ok('mode' in p && 'model' in p);
  await startTalk();
  assert.deepStrictEqual(orders(), ['start'], 'a second one brings back the first');
});

test('what was said stands in the chat like a written message, once', async () => {
  const { chat, say, engine, talk } = await talking();
  say({ type: 'said', message: 'said-1', text: 'Mend the date' });
  assert.deepStrictEqual(engine.queued(chat.id).map((q) => [q.id, q.text, q.sent]), [['said-1', 'Mend the date', true]]);
  tells(chat, { type: 'turn', id: 'said-1' });
  assert.deepStrictEqual(engine.queued(chat.id), []);
  assert.strictEqual(chat.messages.filter((m) => m.role === 'user' && m.text === 'Mend the date').length, 1);
  assert.strictEqual(talk.theirs, 'Mend the date');
  assert.strictEqual(calls.filter(([n]) => n === 'liveSend').length, 0, 'the session has it already');
});

test('its states, words and questions are known, another talk is not listened to', async () => {
  const { chat, say, talk } = await talking();
  say({ type: 'state', state: 'speaking' });
  say({ type: 'speaks', n: 1, text: 'Done.' });
  assert.deepStrictEqual([talk.state, talk.own, talk.speaks], ['speaking', 'Done.', true]);
  say({ type: 'state', state: 'listening' });
  assert.strictEqual(talk.speaks, false);
  say({ type: 'question', ask: 'q', say: 'Which one?', aloud: true });
  assert.deepStrictEqual(talk.question, { ask: 'q', say: 'Which one?', aloud: true });
  tells(chat, { type: 'talk', id: 'another', event: { type: 'ended' } });
  assert.strictEqual(talk.on, true);
  say({ type: 'ended' });
  assert.deepStrictEqual([talk.on, talk.question], [false, null]);
});

test('held in the middle of a sentence it goes on from there', async () => {
  const { say, talk } = await talking();
  say({ type: 'state', state: 'speaking' });
  say({ type: 'speaks', n: 1, text: 'There are three files in the folder.' });
  assert.deepStrictEqual([talk.speaks, talk.upTo, talk.deaf], [true, 1, '']);
  say({ type: 'spoken', n: 1, heard: 0.5 });
  assert.deepStrictEqual([talk.speaks, talk.upTo, talk.own], [false, 0.5, 'There are three files in the folder.']);
  say({ type: 'speaks', n: 1, text: 'There are three files in the folder.' });
  assert.deepStrictEqual([talk.speaks, talk.upTo], [true, 1]);
  // They wanted something: the rest is not said any more.
  say({ type: 'spoken', n: 1, heard: 0.7 });
  say({ type: 'said', message: 'said-2', text: 'And in the other one?' });
  assert.deepStrictEqual([talk.own, talk.upTo], ['', 1]);
});

test('the camera opens at a click only, and an open one is known in every chat', async () => {
  const { chat, say, store } = await talking();
  const { cameraChat } = await import('../renderer/js/camera.js');
  const { setCamera, stopWatching } = await import('../renderer/js/chat/engine.js');
  const clicks = () => calls.filter(([n]) => n === 'liveCamera').map(([, p]) => [p.chat, p.on]);
  assert.strictEqual(chat.live.camera, null, 'a program without one shows no button');
  tells(chat, { type: 'state', camera: { on: false, allowed: false, asked: false } });
  assert.strictEqual(cameraChat(), null);
  say({ type: 'said', message: 'said-1', text: 'Open the camera and look' });
  tells(chat, { type: 'state', camera: { on: false, allowed: false, asked: true } });
  assert.strictEqual(cameraChat(), chat, 'it waits for the click');
  assert.deepStrictEqual(clicks(), [], 'what was said opened nothing');
  await setCamera(chat.id, true);
  assert.deepStrictEqual(clicks(), [[chat.id, true]]);
  tells(chat, { type: 'state', camera: { on: true, allowed: true, asked: false }, watching: [{ name: 'the camera', camera: true, to: 'api.example.com' }] });
  const { watchingOf } = await import('../renderer/js/activity.js');
  tells(chat, { type: 'state', watching: [{ name: 'the camera', camera: true, to: 'api.example.com' }, { name: 'a film', unseen: 'its window is minimized', tokens_a_minute: 9000 }] });
  assert.deepStrictEqual(watchingOf(chat, true), { names: ['the camera'], what: 'Small pictures go to api.example.com' });
  assert.deepStrictEqual(watchingOf(chat), { names: ['a film'], what: 'Its window is minimized · about 9,000 tokens a minute' });
  // Each of several can end alone; the camera has its own button, one alone the Stop, and an older program names no ids.
  const { watchedApart } = await import('../renderer/js/activity.js');
  const apart = (watching) => { tells(chat, { type: 'state', watching }); return watchedApart(chat); };
  const [camera, film, log] = [{ id: 1, name: 'the camera', camera: true }, { id: 2, name: 'a film' }, { id: 3, name: 'a log' }];
  assert.deepStrictEqual([[camera, film], [film, log], [film], [{ name: 'a film' }, { name: 'a log' }]].map((all) => apart(all).map((w) => w.id)), [[2], [2, 3], [], []]);
  await stopWatching(chat.id, 2);
  assert.deepStrictEqual(calls.at(-1), ['liveUnwatch', { chat: chat.id, id: 2 }]);
  store.createChat();
  assert.strictEqual(cameraChat(), chat, 'also while another chat is on the screen');
  listeners.closed({ chat: chat.id, run: 1, why: 'crash', code: 1, signal: null, error: null });
  assert.strictEqual(cameraChat(), null, 'it went with its program');
});

test('what is watched along ends at a stop also when no reply runs', async () => {
  const { chat, engine } = await talking();
  const { isAlong } = await import('../renderer/js/activity.js');
  const stops = () => calls.filter(([n]) => n === 'liveInterrupt').map(([, p]) => p.chat);
  assert.strictEqual(isAlong(chat), false);
  for (const now of [{ watching: [{ name: 'a film' }] }, { watching: [{ name: 'the camera', camera: true }] }, { listening: ['this computer'], watching: [] }, { listening: [], recording: [{ name: 'Harbor', to: '/a/guide.mp4', goes_on: false }] }]) {
    tells(chat, { type: 'state', ...now });
    assert.strictEqual(isAlong(chat), true, JSON.stringify(now));
  }
  assert.strictEqual(engine.isRunning(chat.id), false);
  engine.stop(chat.id);
  assert.deepStrictEqual(stops(), [], 'only a reply is meant by that');
  engine.stopListening(chat.id);
  assert.deepStrictEqual(stops(), [chat.id]);
  tells(chat, { type: 'state', listening: [], watching: [], recording: [] });
  assert.strictEqual(isAlong(chat), false);
  assert.strictEqual(isAlong(null), false);
});

test('a recording is known in every chat, with its file, until it ends or its program is gone', async () => {
  const { chat, store } = await talking();
  const { recordingOf } = await import('../renderer/js/activity.js');
  const { chatsOf, endsWhat } = await import('../renderer/js/composer/control-line.js');
  assert.strictEqual(recordingOf(chat), null);
  tells(chat, { type: 'state', recording: [{ name: 'Harbor', to: 'C:\\Films\\guide.mp4', goes_on: true }, { name: 'the page', to: '/a/page.mp4', goes_on: false }, null] });
  assert.deepStrictEqual(recordingOf(chat), { names: ['Harbor', 'the page'], what: 'guide.mp4 · page.mp4' });
  chat.title = 'The guide';
  assert.deepStrictEqual(chatsOf(recordingOf, true).map(({ chat: c, now }) => [c.id, now.what]), [[chat.id, 'guide.mp4 · page.mp4']]);
  store.createChat();
  assert.deepStrictEqual(chatsOf(recordingOf, true).map(({ now }) => now.what), ['guide.mp4 · page.mp4 · The guide'], 'also while another chat is on the screen');
  assert.deepStrictEqual(chatsOf(recordingOf), [], 'what is only for its own chat is not here');
  // One stop ends all of it: it says so.
  assert.strictEqual(endsWhat([chat]), 'Stop recording');
  tells(chat, { type: 'state', listening: ['Firefox'], watching: [{ name: 'a film' }] });
  assert.strictEqual(endsWhat([chat]), 'Stop listening, watching, and recording');
  // A program from before says nothing of it.
  tells(chat, { type: 'state', listening: [], watching: [] });
  assert.ok(recordingOf(chat));
  listeners.closed({ chat: chat.id, run: 1, why: 'crash', code: 1, signal: null, error: null });
  assert.strictEqual(recordingOf(chat), null);
});

test('where it cannot listen, the view says so', async () => {
  const { say, talk } = await talking();
  say({ type: 'deaf', why: 'speaks', message: 'I listen again when I have finished.' });
  assert.deepStrictEqual([talk.deaf, talk.deafSays], ['speaks', 'I listen again when I have finished.']);
  say({ type: 'deaf', why: null, message: 'Your last words were lost, please say them again.' });
  assert.deepStrictEqual([talk.deaf, talk.deafSays], ['', 'Your last words were lost, please say them again.']);
  say({ type: 'text', text: 'Again' });
  assert.strictEqual(talk.deafSays, '');
});

test('when it breaks off, what was heard and not sent is given back', async () => {
  const { say, talk, bus } = await talking();
  const told = [];
  bus.on('talk-failed', (t) => told.push(t));
  say({ type: 'error', kind: 'microphone_gone', message: 'The microphone was unplugged', fix: 'Plug it in', text: ' and the ' });
  assert.deepStrictEqual(told, [{ message: 'The microphone was unplugged. Plug it in', lost: 'and the' }]);
  assert.strictEqual(talk.on, false);
});

test('End ends it at once, also where the session says nothing any more', async () => {
  const { talk, chat, startTalk, tellTalk } = await talking();
  const { id } = talk;
  const late = (event) => tells(chat, { type: 'talk', id, event });
  late({ type: 'state', state: 'thinking' });
  tellTalk('stop');
  assert.deepStrictEqual([talk.on, orders()], [false, ['start', 'stop']]);
  // What comes late of it brings nothing back, and ends no other one.
  late({ type: 'state', state: 'speaking' });
  assert.strictEqual(talk.on, false);
  assert.strictEqual(await startTalk(), null);
  late({ type: 'ended' });
  assert.deepStrictEqual([talk.on, talk.state], [true, 'preparing']);
});

test('ended while it still gets ready, nothing is said of it', async () => {
  const { startTalk, tellTalk, talk } = await parts;
  const starting = startTalk();
  tellTalk('stop');
  answer = { ok: false, error: 'The session was closed.' };
  assert.strictEqual(await starting, null);
  assert.strictEqual(talk.on, false);
});

test('a session that cannot be started ends it with the reason', async () => {
  const { startTalk, talk } = await parts;
  answer = { ok: false, error: 'No model is set.' };
  assert.match(await startTalk(), /No model/);
  assert.strictEqual(talk.on, false);
});

test('held to talk: one press and one release, and nothing where it listens all the time', async () => {
  const { store, holdTalk, talk, startTalk } = await parts;
  store.state.prefs.talkHands = 'key';
  await startTalk();
  assert.strictEqual(calls.find(([n]) => n === 'liveTalk')[1].hands, 'key');
  for (const down of [true, true, false, false]) holdTalk(down);
  assert.deepStrictEqual(orders(), ['start', 'press', 'release']);
  store.state.prefs.talkHands = 'free';
  listeners.closed({ chat: talk.chatId, run: 1, why: 'crash', code: 1, signal: null, error: null });
  calls.length = 0;
  await startTalk();
  holdTalk(true);
  assert.deepStrictEqual(orders(), ['start']);
});
